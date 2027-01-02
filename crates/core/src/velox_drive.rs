//! Safe, zero-polling, anti-reparse P2P folder scanner and deterministic delta planner
//! for `VeloxDrive` (`ControlMessage::CompanionV3`, tag `37`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

use crate::protocol::{
    AetherDriveEntry, MAX_DRIVE_MANIFEST_ENTRIES, MAX_DRIVE_REL_PATH_BYTES,
};

/// Maximum directory recursion depth inside a `VeloxDrive` root (`1..=6` path segments).
pub const MAX_DRIVE_SCAN_DEPTH: usize = 6;
/// Maximum size of a single file indexed by `VeloxDrive` (`512 MiB`).
pub const MAX_DRIVE_SINGLE_FILE_BYTES: u64 = 512 * 1024 * 1024;
/// Maximum cumulative byte size across all files in a `VeloxDrive` manifest (`2 GiB`).
pub const MAX_DRIVE_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Streaming read chunk size for computing file SHA-256 digests (`64 KiB`).
const DRIVE_HASH_CHUNK_BYTES: usize = 64 * 1024;

const WINDOWS_RESERVED_DEVICE_NAMES: [&str; 25] = [
    "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "CLOCK$", "COM1", "COM2", "COM3", "COM4",
    "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6",
    "LPT7", "LPT8", "LPT9",
];

fn is_disallowed_path_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

fn is_windows_reserved_device_stem(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment).trim_end();
    if WINDOWS_RESERVED_DEVICE_NAMES
        .iter()
        .any(|&reserved| stem.eq_ignore_ascii_case(reserved))
    {
        return true;
    }
    // Also reject Win32 ISO-8859-1 superscript device aliases (`COM¹..³`, `LPT¹..³`).
    let mut chars = stem.chars();
    let (Some(c0), Some(c1), Some(c2), Some(c3), None) = (
        chars.next(),
        chars.next(),
        chars.next(),
        chars.next(),
        chars.next(),
    ) else {
        return false;
    };
    let prefix_matches = (c0.eq_ignore_ascii_case(&'c')
        && c1.eq_ignore_ascii_case(&'o')
        && c2.eq_ignore_ascii_case(&'m'))
        || (c0.eq_ignore_ascii_case(&'l')
            && c1.eq_ignore_ascii_case(&'p')
            && c2.eq_ignore_ascii_case(&'t'));
    prefix_matches && matches!(c3, '\u{00B9}' | '\u{00B2}' | '\u{00B3}')
}

fn is_hidden_or_temp_segment(segment: &str) -> bool {
    if segment.starts_with('.') {
        return true;
    }
    let lower = segment.to_ascii_lowercase();
    lower.ends_with(".part") || lower.ends_with(".tmp")
}

/// Validates and normalizes a relative path inside `VeloxDrive`:
/// - Normalizes `\` separators to `/`.
/// - Enforces `1..=MAX_DRIVE_REL_PATH_BYTES` (`240` bytes) and rejects NUL/control/Bidi chars.
/// - Rejects traversal (`.` / `..`), absolute/root-relative/UNC paths (leading `/` or `\`),
///   trailing slashes, empty segments, drive letters / NTFS ADS (`:`), Win32 wildcards (`*?<>|"`),
///   segments with trailing dots or spaces, Windows reserved device names (`CON`, `PRN`, `AUX`,
///   `NUL`, `COM1..9`, `LPT1..9`), and hidden/temp `.velox-resume`/`.`/`.part`/`.tmp` segments.
pub fn validate_drive_rel_path(rel: &str) -> Result<String, String> {
    if rel.is_empty() {
        return Err("drive relative path cannot be empty".to_owned());
    }
    if rel.len() > MAX_DRIVE_REL_PATH_BYTES {
        return Err(format!(
            "drive relative path exceeds {MAX_DRIVE_REL_PATH_BYTES} bytes"
        ));
    }
    if rel.chars().any(is_disallowed_path_char) {
        return Err("drive relative path contains control or Bidi characters".to_owned());
    }
    if rel.starts_with('/') || rel.starts_with('\\') {
        return Err("drive relative path must not be absolute or UNC".to_owned());
    }
    if rel.ends_with('/') || rel.ends_with('\\') {
        return Err("drive relative path must not end with a directory separator".to_owned());
    }
    if rel
        .bytes()
        .any(|b| matches!(b, b':' | b'*' | b'?' | b'"' | b'<' | b'>' | b'|'))
    {
        return Err(
            "drive relative path contains forbidden drive-letter, ADS, or wildcard character"
                .to_owned(),
        );
    }

    let normalized = if rel.contains('\\') {
        rel.replace('\\', "/")
    } else {
        rel.to_owned()
    };

    for seg in normalized.split('/') {
        if seg.is_empty() {
            return Err("drive relative path contains an empty segment".to_owned());
        }
        if seg == "." || seg == ".." {
            return Err("drive relative path traversal segment is forbidden".to_owned());
        }
        if seg.ends_with('.') || seg.ends_with(' ') || seg.trim().is_empty() {
            return Err(
                "drive relative path segment has trailing dot/space or whitespace-only name"
                    .to_owned(),
            );
        }
        if is_hidden_or_temp_segment(seg) {
            return Err("hidden or temporary (.velox-resume/.part/.tmp) drive path is forbidden".to_owned());
        }
        if is_windows_reserved_device_stem(seg) {
            return Err("drive relative path contains Windows reserved device name".to_owned());
        }
    }

    Ok(normalized)
}

fn is_symlink_or_reparse_meta(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

fn is_hidden_os_meta(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x0000_0002;
        const FILE_ATTRIBUTE_SYSTEM: u32 = 0x0000_0004;
        if (meta.file_attributes() & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM)) != 0 {
            return true;
        }
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
    }
    false
}

fn open_regular_file_no_reparse(path: &Path) -> io::Result<fs::File> {
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    if is_symlink_or_reparse_meta(&meta) || !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "target is a symlink, reparse point, or non-regular file",
        ));
    }
    Ok(file)
}

fn hash_file_streaming(file: &mut fs::File, max_bytes: u64) -> io::Result<Option<(u64, String)>> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; DRIVE_HASH_CHUNK_BYTES];
    let mut total_read = 0u64;
    loop {
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        total_read = total_read.saturating_add(n as u64);
        if total_read > max_bytes {
            return Ok(None);
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(Some((total_read, hex)))
}

struct DriveScanState {
    entries: Vec<AetherDriveEntry>,
    total_bytes: u64,
    chunk_buf_ready: bool,
}

fn walk_drive_dir(
    dir: &Path,
    prefix: &str,
    depth: usize,
    state: &mut DriveScanState,
) -> Result<(), String> {
    if depth > MAX_DRIVE_SCAN_DEPTH || state.entries.len() >= MAX_DRIVE_MANIFEST_ENTRIES {
        return Ok(());
    }

    let read_dir = fs::read_dir(dir)
        .map_err(|e| format!("failed to read VeloxDrive directory '{}': {e}", dir.display()))?;

    let mut children: Vec<(String, std::path::PathBuf)> = Vec::new();
    for item in read_dir {
        let Ok(entry) = item else {
            continue;
        };
        let os_name = entry.file_name();
        let Some(name) = os_name.to_str() else {
            continue;
        };
        if is_hidden_or_temp_segment(name) {
            continue;
        }
        children.push((name.to_owned(), entry.path()));
    }
    children.sort_by(|a, b| a.0.cmp(&b.0));

    for (name, path) in children {
        if state.entries.len() >= MAX_DRIVE_MANIFEST_ENTRIES {
            break;
        }

        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if is_symlink_or_reparse_meta(&meta) || is_hidden_os_meta(&meta) {
            continue;
        }

        let candidate_rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let Ok(rel_path) = validate_drive_rel_path(&candidate_rel) else {
            continue;
        };

        if meta.is_dir() {
            if depth < MAX_DRIVE_SCAN_DEPTH {
                walk_drive_dir(&path, &rel_path, depth + 1, state)?;
            }
        } else if meta.is_file() {
            let prelim_size = meta.len();
            if prelim_size > MAX_DRIVE_SINGLE_FILE_BYTES {
                continue;
            }
            if state.total_bytes.saturating_add(prelim_size) > MAX_DRIVE_TOTAL_BYTES {
                continue;
            }

            let Ok(mut file) = open_regular_file_no_reparse(&path) else {
                continue;
            };
            let Ok(fmeta) = file.metadata() else {
                continue;
            };
            if is_hidden_os_meta(&fmeta) || fmeta.len() > MAX_DRIVE_SINGLE_FILE_BYTES {
                continue;
            }
            let remaining_budget = MAX_DRIVE_TOTAL_BYTES
                .saturating_sub(state.total_bytes)
                .min(MAX_DRIVE_SINGLE_FILE_BYTES);
            let Ok(Some((actual_size, sha256_hex))) =
                hash_file_streaming(&mut file, remaining_budget)
            else {
                continue;
            };

            let mtime_unix = fmeta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());

            state.total_bytes = state.total_bytes.saturating_add(actual_size);
            state.entries.push(AetherDriveEntry {
                rel_path,
                size_bytes: actual_size,
                mtime_unix,
                sha256_hex,
            });
        }
    }

    let _ = state.chunk_buf_ready;
    Ok(())
}

fn verify_ancestors_no_reparse(path: &Path) -> Result<(), String> {
    let mut cur = path.parent();
    while let Some(anc) = cur {
        if anc.as_os_str().is_empty() {
            break;
        }
        match fs::symlink_metadata(anc) {
            Ok(anc_meta) => {
                if is_symlink_or_reparse_meta(&anc_meta) {
                    return Err(format!(
                        "VeloxDrive ancestor path '{}' cannot be a symlink or reparse point",
                        anc.display()
                    ));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(format!(
                    "failed to inspect VeloxDrive ancestor '{}': {err}",
                    anc.display()
                ));
            }
        }
        cur = anc.parent();
    }
    Ok(())
}

/// Scans `root` on demand (zero background polling) to build a bounded `VeloxDrive` manifest:
/// - Verifies every existing ancestor of `root` and `root` itself are real directories (not symlinks
///   or Windows NTFS reparse points / junctions), creating `root` if missing.
/// - Walks up to depth `6`, maximum `500` files (`MAX_DRIVE_MANIFEST_ENTRIES`), single file cap
///   `512 MiB`, cumulative cap `2 GiB`, skipping symlinks/reparse points and hidden/temp files.
/// - Computes lowercase SHA-256 hex digests streaming in `64 KiB` chunks.
pub fn scan_drive_directory(root: &Path) -> Result<Vec<AetherDriveEntry>, String> {
    if root.as_os_str().is_empty() {
        return Err("VeloxDrive root path cannot be empty".to_owned());
    }
    verify_ancestors_no_reparse(root)?;

    match fs::symlink_metadata(root) {
        Ok(meta) => {
            if is_symlink_or_reparse_meta(&meta) {
                return Err("VeloxDrive root cannot be a symlink or reparse point".to_owned());
            }
            if !meta.is_dir() {
                return Err("VeloxDrive root path exists and is not a directory".to_owned());
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(root).map_err(|e| {
                format!(
                    "failed to create VeloxDrive directory '{}': {e}",
                    root.display()
                )
            })?;
            verify_ancestors_no_reparse(root)?;
            let created_meta = fs::symlink_metadata(root).map_err(|e| {
                format!(
                    "failed to verify created VeloxDrive directory '{}': {e}",
                    root.display()
                )
            })?;
            if is_symlink_or_reparse_meta(&created_meta) || !created_meta.is_dir() {
                return Err(
                    "created VeloxDrive root failed anti-reparse directory check".to_owned(),
                );
            }
        }
        Err(err) => {
            return Err(format!(
                "failed to inspect VeloxDrive root '{}': {err}",
                root.display()
            ));
        }
    }

    let mut state = DriveScanState {
        entries: Vec::new(),
        total_bytes: 0,
        chunk_buf_ready: true,
    };
    walk_drive_dir(root, "", 1, &mut state)?;
    state.entries.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(state.entries)
}

/// Bidirectional delta sync plan computed from a local and remote `VeloxDrive` manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveSyncPlan {
    pub files_to_pull: Vec<String>,
    pub files_to_push: Vec<String>,
}

/// Computes a deterministic, ping-pong-free sync plan between `local` and `remote` manifests:
/// - Present only in `remote` -> `files_to_pull`
/// - Present only in `local` -> `files_to_push`
/// - Present in both with identical SHA-256 -> already synchronized (no action)
/// - Present in both with different SHA-256 -> newer `mtime_unix` wins; on equal `mtime_unix`,
///   lexicographically larger lowercase `sha256_hex` wins symmetrically on both peers so neither
///   side ever ping-pongs.
pub fn compute_drive_sync_plan(
    local: &[AetherDriveEntry],
    remote: &[AetherDriveEntry],
) -> DriveSyncPlan {
    let mut local_map: BTreeMap<String, (&AetherDriveEntry, String)> = BTreeMap::new();
    for entry in local {
        if let Ok(clean_path) = validate_drive_rel_path(&entry.rel_path) {
            let lower_sha = entry.sha256_hex.to_ascii_lowercase();
            if lower_sha.len() == 64
                && lower_sha
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            {
                local_map.insert(clean_path, (entry, lower_sha));
            }
        }
    }

    let mut remote_map: BTreeMap<String, (&AetherDriveEntry, String)> = BTreeMap::new();
    for entry in remote {
        if let Ok(clean_path) = validate_drive_rel_path(&entry.rel_path) {
            let lower_sha = entry.sha256_hex.to_ascii_lowercase();
            if lower_sha.len() == 64
                && lower_sha
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            {
                remote_map.insert(clean_path, (entry, lower_sha));
            }
        }
    }

    let all_paths: BTreeSet<&String> = local_map.keys().chain(remote_map.keys()).collect();
    let mut files_to_pull = Vec::new();
    let mut files_to_push = Vec::new();

    for path in all_paths {
        match (local_map.get(path), remote_map.get(path)) {
            (None, Some(_)) => files_to_pull.push(path.clone()),
            (Some(_), None) => files_to_push.push(path.clone()),
            (Some((l_entry, l_sha)), Some((r_entry, r_sha))) => {
                if l_sha == r_sha {
                    continue;
                }
                if r_entry.mtime_unix > l_entry.mtime_unix {
                    files_to_pull.push(path.clone());
                } else if l_entry.mtime_unix > r_entry.mtime_unix {
                    files_to_push.push(path.clone());
                } else if r_sha > l_sha {
                    files_to_pull.push(path.clone());
                } else {
                    files_to_push.push(path.clone());
                }
            }
            (None, None) => {}
        }
    }

    DriveSyncPlan {
        files_to_pull,
        files_to_push,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static DRIVE_TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn unique_drive_temp_dir(label: &str) -> PathBuf {
        let pid = std::process::id();
        let seq = DRIVE_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("velox_drive_test_{label}_{pid}_{seq}"))
    }

    #[test]
    fn validate_drive_rel_path_normalizes_and_rejects_traversal_reserved_and_temp_names() {
        assert_eq!(
            validate_drive_rel_path("notes.txt").expect("simple file"),
            "notes.txt"
        );
        assert_eq!(
            validate_drive_rel_path(r"docs\2026\report_v1.pdf").expect("backslash normalize"),
            "docs/2026/report_v1.pdf"
        );
        assert_eq!(
            validate_drive_rel_path("CONSOLE.txt").expect("non-reserved prefix"),
            "CONSOLE.txt"
        );
        assert_eq!(
            validate_drive_rel_path("COM10.log").expect("COM10 allowed"),
            "COM10.log"
        );

        let long_seg = "a".repeat(241);
        for bad in [
            "",
            "/etc/passwd",
            r"\Windows\System32\cmd.exe",
            r"\\server\share\secret.txt",
            "C:/Users/test.txt",
            r"C:\Users\test.txt",
            "C:relative.txt",
            "file.txt:Zone.Identifier",
            "..",
            "../secret.txt",
            r"sub\..\secret.txt",
            "sub/./file.txt",
            "sub//file.txt",
            "trailing/",
            r"trailing\",
            "trailing_dot./file.txt",
            "file_trailing_dot.",
            "trailing_space /file.txt",
            "file_trailing_space ",
            ".velox-resume/chunk.bin",
            "sub/.velox-resume/state",
            ".hidden",
            "sub/.DS_Store",
            "download.mp4.part",
            "download.MP4.PART",
            "draft.docx.tmp",
            "draft.TMP",
            "CON",
            "con.txt",
            "sub/PRN.pdf",
            "AUX.tar.gz",
            "nul",
            "COM1.log",
            "com9",
            "LPT1.bin",
            "lpt9.doc",
            "CON .txt",
            "COM\u{00B9}.txt",
            "bad*wild.txt",
            "bad?wild.txt",
            "bad|pipe.txt",
            "bad\0nul.txt",
            "bad\nline.txt",
            "spoof\u{202E}txt.exe",
            long_seg.as_str(),
        ] {
            assert!(
                validate_drive_rel_path(bad).is_err(),
                "expected validate_drive_rel_path to reject {bad:?}"
            );
        }
    }

    #[test]
    fn scan_drive_directory_creates_missing_root_hashes_chunks_and_enforces_depth_6() {
        let base = unique_drive_temp_dir("scan");
        let missing_root = base.join("VeloxDrive");
        assert!(!missing_root.exists());

        // 1. Missing root is created cleanly and returns empty manifest.
        let initial = scan_drive_directory(&missing_root).expect("create & scan missing root");
        assert!(missing_root.is_dir());
        assert!(initial.is_empty());

        // 2. Write multi-chunk (> 64 KiB) file, nested depth-6 file, depth-7 file, and hidden/temp files.
        let big_payload = vec![0x5Au8; 150 * 1024];
        let mut expected_hasher = Sha256::new();
        expected_hasher.update(&big_payload);
        let mut expected_big_sha = String::new();
        for b in expected_hasher.finalize() {
            let _ = write!(&mut expected_big_sha, "{b:02x}");
        }
        fs::write(missing_root.join("big.bin"), &big_payload).expect("write big.bin");

        // Depth 6: d1/d2/d3/d4/d5/leaf6.txt (6 components -> included!)
        let d5 = missing_root
            .join("d1")
            .join("d2")
            .join("d3")
            .join("d4")
            .join("d5");
        fs::create_dir_all(&d5).expect("create d5");
        fs::write(d5.join("leaf6.txt"), b"hello-depth-6").expect("write leaf6");

        // Depth 7: d1/d2/d3/d4/d5/d6/leaf7.txt (7 components -> skipped!)
        let d6 = d5.join("d6");
        fs::create_dir_all(&d6).expect("create d6");
        fs::write(d6.join("leaf7.txt"), b"too-deep").expect("write leaf7");

        // Hidden / temp / resume artifacts -> skipped!
        let resume_dir = missing_root.join(".velox-resume");
        fs::create_dir_all(&resume_dir).expect("create .velox-resume");
        fs::write(resume_dir.join("deadbeef.part"), b"partial").expect("write resume");
        fs::write(missing_root.join(".secret"), b"dotfile").expect("write dotfile");
        fs::write(missing_root.join("incomplete.zip.part"), b"part").expect("write .part");
        fs::write(missing_root.join("atomic.json.tmp"), b"tmp").expect("write .tmp");

        let scanned = scan_drive_directory(&missing_root).expect("scan populated root");
        let paths: Vec<&str> = scanned.iter().map(|e| e.rel_path.as_str()).collect();
        assert_eq!(paths, vec!["big.bin", "d1/d2/d3/d4/d5/leaf6.txt"]);
        assert_eq!(scanned[0].size_bytes, big_payload.len() as u64);
        assert_eq!(scanned[0].sha256_hex, expected_big_sha);
        assert!(scanned[0].mtime_unix > 0);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn scan_drive_directory_rejects_reparse_root_and_skips_nested_reparse_points() {
        let base = unique_drive_temp_dir("reparse");
        let outside = base.join("outside_secret");
        let drive_root = base.join("drive_root");
        fs::create_dir_all(&outside).expect("create outside");
        fs::create_dir_all(&drive_root).expect("create drive_root");
        fs::write(outside.join("passwords.txt"), b"top-secret").expect("write secret");
        fs::write(drive_root.join("safe.txt"), b"public-note").expect("write safe");

        let nested_link = drive_root.join("linked_outside");
        let root_link = base.join("root_junction");

        #[cfg(windows)]
        let (nested_ok, root_ok) = {
            let s1 = std::process::Command::new("cmd")
                .args([
                    "/C",
                    "mklink",
                    "/J",
                    &nested_link.to_string_lossy(),
                    &outside.to_string_lossy(),
                ])
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            let s2 = std::process::Command::new("cmd")
                .args([
                    "/C",
                    "mklink",
                    "/J",
                    &root_link.to_string_lossy(),
                    &outside.to_string_lossy(),
                ])
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            (s1, s2)
        };

        #[cfg(unix)]
        let (nested_ok, root_ok) = (
            std::os::unix::fs::symlink(&outside, &nested_link).is_ok(),
            std::os::unix::fs::symlink(&outside, &root_link).is_ok(),
        );

        #[cfg(not(any(windows, unix)))]
        let (nested_ok, root_ok) = (false, false);

        assert!(nested_ok && root_ok, "must create test junction/symlink");

        // 1. Root itself being a symlink/junction MUST return Err!
        assert!(
            scan_drive_directory(&root_link).is_err(),
            "reparse/symlink VeloxDrive root must be rejected"
        );

        // 2. Nested symlink/junction inside valid root MUST be skipped without following!
        let scanned = scan_drive_directory(&drive_root).expect("scan drive_root");
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].rel_path, "safe.txt");

        #[cfg(windows)]
        {
            let _ = fs::remove_dir(&nested_link);
            let _ = fs::remove_dir(&root_link);
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn compute_drive_sync_plan_resolves_missing_mtime_and_symmetric_sha256_tie_breaker() {
        let sha_a = "1111111111111111111111111111111111111111111111111111111111111111";
        let sha_b = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
        let sha_same = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

        let peer_1 = vec![
            // Same hash -> no sync
            AetherDriveEntry {
                rel_path: "same.txt".to_owned(),
                size_bytes: 10,
                mtime_unix: 100,
                sha256_hex: sha_same.to_owned(),
            },
            // Only on peer_1 -> push from peer_1, pull on peer_2
            AetherDriveEntry {
                rel_path: "only_p1.txt".to_owned(),
                size_bytes: 20,
                mtime_unix: 200,
                sha256_hex: sha_a.to_owned(),
            },
            // Newer on peer_1 -> push from peer_1, pull on peer_2
            AetherDriveEntry {
                rel_path: "newer_p1.txt".to_owned(),
                size_bytes: 30,
                mtime_unix: 500,
                sha256_hex: sha_a.to_owned(),
            },
            // Newer on peer_2 -> pull on peer_1, push from peer_2
            AetherDriveEntry {
                rel_path: "newer_p2.txt".to_owned(),
                size_bytes: 40,
                mtime_unix: 300,
                sha256_hex: sha_b.to_owned(),
            },
            // Equal mtime (777), different sha -> sha_b > sha_a wins deterministically on BOTH sides!
            AetherDriveEntry {
                rel_path: "tie.txt".to_owned(),
                size_bytes: 50,
                mtime_unix: 777,
                sha256_hex: sha_a.to_owned(),
            },
        ];

        let peer_2 = vec![
            AetherDriveEntry {
                rel_path: "same.txt".to_owned(),
                size_bytes: 10,
                mtime_unix: 999,
                sha256_hex: sha_same.to_owned(),
            },
            AetherDriveEntry {
                rel_path: "only_p2.txt".to_owned(),
                size_bytes: 25,
                mtime_unix: 210,
                sha256_hex: sha_b.to_owned(),
            },
            AetherDriveEntry {
                rel_path: "newer_p1.txt".to_owned(),
                size_bytes: 30,
                mtime_unix: 400,
                sha256_hex: sha_b.to_owned(),
            },
            AetherDriveEntry {
                rel_path: "newer_p2.txt".to_owned(),
                size_bytes: 40,
                mtime_unix: 600,
                sha256_hex: sha_a.to_owned(),
            },
            AetherDriveEntry {
                rel_path: "tie.txt".to_owned(),
                size_bytes: 50,
                mtime_unix: 777,
                sha256_hex: sha_b.to_owned(),
            },
        ];

        let plan_p1 = compute_drive_sync_plan(&peer_1, &peer_2);
        let plan_p2 = compute_drive_sync_plan(&peer_2, &peer_1);

        assert_eq!(
            plan_p1.files_to_pull,
            vec![
                "newer_p2.txt".to_owned(),
                "only_p2.txt".to_owned(),
                "tie.txt".to_owned()
            ]
        );
        assert_eq!(
            plan_p1.files_to_push,
            vec!["newer_p1.txt".to_owned(), "only_p1.txt".to_owned()]
        );

        // Exact mirror symmetry guarantees zero ping-pong!
        assert_eq!(plan_p1.files_to_pull, plan_p2.files_to_push);
        assert_eq!(plan_p1.files_to_push, plan_p2.files_to_pull);
    }

    #[cfg(windows)]
    #[test]
    fn scan_drive_directory_rejects_ntfs_junction_in_ancestor_chain() {
        use std::process::Command;

        let base = std::env::temp_dir().join(format!(
            "velox_drive_anc_reparse_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let real_target = base.join("real_target");
        let real_sub = real_target.join("VeloxDrive");
        fs::create_dir_all(&real_sub).expect("create real target");
        fs::write(real_sub.join("secret.txt"), b"top-secret").expect("write secret");

        let junc_parent = base.join("junction_parent");
        let status = Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &junc_parent.to_string_lossy(),
                &real_target.to_string_lossy(),
            ])
            .status()
            .expect("run mklink /J");
        assert!(status.success(), "mklink /J must succeed on NTFS");

        // Both existing root under junction AND not-yet-created root under junction MUST fail!
        let existing_under_junc = junc_parent.join("VeloxDrive");
        let missing_under_junc = junc_parent.join("NewSub").join("VeloxDrive");
        assert!(
            scan_drive_directory(&existing_under_junc).is_err(),
            "existing root beneath NTFS junction ancestor must be rejected"
        );
        assert!(
            scan_drive_directory(&missing_under_junc).is_err(),
            "missing root beneath NTFS junction ancestor must be rejected before mkdir"
        );
        assert!(!real_target.join("NewSub").exists());

        let _ = fs::remove_dir(&junc_parent);
        let _ = fs::remove_dir_all(&base);
    }
}
