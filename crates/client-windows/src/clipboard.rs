use std::path::PathBuf;

use thiserror::Error;
use velox_core::audio::clipboard_hash;
use velox_core::protocol::{
    ClipboardPayload, ProtocolError, MAX_CLIPBOARD_BYTES, MAX_CLIPBOARD_FILES,
    MAX_CLIPBOARD_IMAGE_BYTES, MAX_CLIPBOARD_IMAGE_DIMENSION,
};

/// Maximum auto-push file clipboard size (`Ctrl+C` files on Client -> `Ctrl+V` on Host): 256 MiB.
pub const MAX_CLIPBOARD_AUTO_PUSH_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum auto-push file count for clipboard file sync.
pub const MAX_CLIPBOARD_AUTO_PUSH_FILES: usize = 2_000;

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const DROPFILES_HEADER_BYTES: usize = 20;
const MAX_DIB_INPUT_BYTES: usize = 64 * 1024 * 1024;
const MAX_DECODED_BGRA_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum ClipboardError {
    #[error("clipboard payload validation failed: {0}")]
    Protocol(#[from] ProtocolError),
    #[error("clipboard text exceeds {MAX_CLIPBOARD_BYTES} bytes or contains NUL")]
    InvalidText,
    #[error("clipboard image invalid or exceeds {MAX_CLIPBOARD_IMAGE_BYTES} bytes")]
    InvalidImage,
    #[error("clipboard file list is empty, exceeds {MAX_CLIPBOARD_FILES} items, or contains NUL")]
    InvalidFiles,
    #[cfg(windows)]
    #[error("Win32 clipboard operation '{op}' failed: {detail}")]
    Win32 { op: &'static str, detail: String },
    #[cfg(not(windows))]
    #[error("Win32 clipboard is only supported on Windows")]
    UnsupportedPlatform,
}

/// Outbound local clipboard modification detected on the Windows viewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalClipboardChange {
    Text(ClipboardPayload),
    Image(ClipboardPayload),
    /// Raw `CF_DIB`/`CF_DIBV5` bytes copied on the UI thread in `< 1 ms` so WIC PNG compression
    /// runs off the UI thread without ever blocking Direct3D 11 video rendering.
    RawDib { hash: u64, dib_bytes: Vec<u8> },
    Files { hash: u64, paths: Vec<PathBuf> },
}

/// Result of attempting to read the local OS clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalReadOutcome {
    Changed(LocalClipboardChange),
    EmptyOrUnsupported,
    /// Another application briefly held the Win32 clipboard lock (`OpenClipboard` failed).
    /// Callers MUST NOT advance `last_seq` so the next focus / `Ctrl+V` / timer retries.
    Busy,
}

/// Inbound remote clipboard payload pre-decoded off the UI thread so the viewer window can apply
/// it to Win32 with its real `owner_hwnd` in sub-millisecond time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreparedRemoteClipboard {
    Text {
        hash: u64,
        content: String,
    },
    Image {
        hash: u64,
        png_bytes: Vec<u8>,
        dib_bytes: Vec<u8>,
    },
    Files {
        hash: u64,
        paths: Vec<PathBuf>,
    },
}

impl PreparedRemoteClipboard {
    pub const fn hash(&self) -> u64 {
        match self {
            Self::Text { hash, .. } | Self::Image { hash, .. } | Self::Files { hash, .. } => *hash,
        }
    }
}

fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Computes a deterministic, order-independent 64-bit FNV-1a anti-loop hash for a local `CF_HDROP`
/// path list (normalized lowercase and sorted to match `host-windows`).
pub fn compute_files_clipboard_hash(paths: &[PathBuf]) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    let mut normalized: Vec<String> = paths
        .iter()
        .map(|p| p.to_string_lossy().to_ascii_lowercase())
        .collect();
    normalized.sort_unstable();
    let mut h = fnv1a_update(FNV_OFFSET, b"VELOX_CLIP_LOCAL_FILES_V1\0");
    for s in &normalized {
        let len_u32 = u32::try_from(s.len()).unwrap_or(u32::MAX);
        h = fnv1a_update(h, &len_u32.to_be_bytes());
        h = fnv1a_update(h, s.as_bytes());
    }
    h
}

/// Computes a deterministic 64-bit FNV-1a hash over raw `CF_DIB`/`CF_DIBV5` bytes.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn compute_raw_dib_clipboard_hash(dib_bytes: &[u8]) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    let h = fnv1a_update(FNV_OFFSET, b"VELOX_CLIP_RAW_DIB_V1\0");
    fnv1a_update(h, dib_bytes)
}

/// Trims trailing allocator padding after a PNG's `IEND` chunk so `GlobalSize` rounding never
/// perturbs anti-loop FNV-1a hashes or wastes bandwidth.
pub fn trim_png_to_iend(png_bytes: &[u8]) -> &[u8] {
    if png_bytes.len() < 24 || &png_bytes[0..8] != PNG_MAGIC {
        return png_bytes;
    }
    let mut offset = 8usize;
    while offset.saturating_add(12) <= png_bytes.len() {
        let chunk_len = u32::from_be_bytes([
            png_bytes[offset],
            png_bytes[offset + 1],
            png_bytes[offset + 2],
            png_bytes[offset + 3],
        ]) as usize;
        let chunk_type = &png_bytes[offset + 4..offset + 8];
        let Some(chunk_end) = offset.checked_add(12).and_then(|v| v.checked_add(chunk_len)) else {
            break;
        };
        if chunk_end > png_bytes.len() {
            break;
        }
        if chunk_type == b"IEND" {
            return &png_bytes[..chunk_end];
        }
        offset = chunk_end;
    }
    png_bytes
}

/// Extracts `(width, height)` from a valid PNG header (`IHDR` chunk) without COM overhead.
pub fn parse_png_dimensions(png_bytes: &[u8]) -> Option<(u32, u32)> {
    if png_bytes.len() < 24 || png_bytes.len() > MAX_CLIPBOARD_IMAGE_BYTES {
        return None;
    }
    if &png_bytes[0..8] != PNG_MAGIC || &png_bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([png_bytes[16], png_bytes[17], png_bytes[18], png_bytes[19]]);
    let height = u32::from_be_bytes([png_bytes[20], png_bytes[21], png_bytes[22], png_bytes[23]]);
    if width == 0
        || height == 0
        || width > MAX_CLIPBOARD_IMAGE_DIMENSION
        || height > MAX_CLIPBOARD_IMAGE_DIMENSION
    {
        return None;
    }
    Some((width, height))
}

/// Prepends a valid 14-byte `BITMAPFILEHEADER` to a Win32 `CF_DIB`/`CF_DIBV5` memory block so
/// Windows Imaging Component (`IWICImagingFactory`) can decode any DIB variant cleanly.
pub fn build_bmp_from_dib(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 40 || dib.len() > MAX_DIB_INPUT_BYTES {
        return None;
    }
    let bi_size = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]);
    if bi_size < 40 || (bi_size as usize) > dib.len() {
        return None;
    }
    let bi_bit_count = u16::from_le_bytes([dib[14], dib[15]]);
    let bi_compression = u32::from_le_bytes([dib[16], dib[17], dib[18], dib[19]]);
    let bi_clr_used = u32::from_le_bytes([dib[32], dib[33], dib[34], dib[35]]);

    const BI_BITFIELDS: u32 = 3;
    let bitfields_mask_bytes: u64 =
        if bi_size == 40 && bi_compression == BI_BITFIELDS && (bi_bit_count == 16 || bi_bit_count == 32)
        {
            12
        } else {
            0
        };

    let palette_entries: u64 = if bi_clr_used > 0 {
        u64::from(bi_clr_used)
    } else if bi_bit_count > 0 && bi_bit_count <= 8 {
        1u64 << bi_bit_count
    } else {
        0
    };
    let color_table_bytes = palette_entries.checked_mul(4)?;
    let total_file_size = 14usize.checked_add(dib.len())?;
    let bf_size = u32::try_from(total_file_size).ok()?;
    let off_bits_u64 = 14u64
        .checked_add(u64::from(bi_size))?
        .checked_add(bitfields_mask_bytes)?
        .checked_add(color_table_bytes)?;
    if off_bits_u64 > (total_file_size as u64) {
        return None;
    }
    let bf_off_bits = u32::try_from(off_bits_u64).ok()?;

    let mut out = Vec::with_capacity(total_file_size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&bf_size.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&bf_off_bits.to_le_bytes());
    out.extend_from_slice(dib);
    Some(out)
}

/// Encodes a list of filesystem paths into a Win32 `CF_HDROP` `DROPFILES` UTF-16LE buffer.
pub fn encode_dropfiles_bytes(paths: &[PathBuf]) -> Result<Vec<u8>, ClipboardError> {
    if paths.is_empty() || paths.len() > MAX_CLIPBOARD_FILES {
        return Err(ClipboardError::InvalidFiles);
    }

    let mut utf16_units: Vec<u16> = Vec::new();
    for path in paths {
        let s = path.as_os_str();
        if s.is_empty() {
            return Err(ClipboardError::InvalidFiles);
        }
        #[cfg(windows)]
        let units: Vec<u16> = {
            use std::os::windows::ffi::OsStrExt;
            s.encode_wide().collect()
        };
        #[cfg(not(windows))]
        let units: Vec<u16> = s.to_string_lossy().encode_utf16().collect();

        if units.is_empty() || units.contains(&0) {
            return Err(ClipboardError::InvalidFiles);
        }
        utf16_units.extend_from_slice(&units);
        utf16_units.push(0);
    }
    // Double-NUL terminator required by Win32 `DROPFILES`.
    utf16_units.push(0);

    let byte_len = DROPFILES_HEADER_BYTES
        .checked_add(utf16_units.len().checked_mul(2).ok_or(ClipboardError::InvalidFiles)?)
        .ok_or(ClipboardError::InvalidFiles)?;
    let mut buf = Vec::with_capacity(byte_len);
    // DROPFILES header (20 bytes): pFiles=20, pt=(0,0), fNC=0, fWide=1.
    buf.extend_from_slice(&(DROPFILES_HEADER_BYTES as u32).to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&1u32.to_le_bytes());
    for unit in utf16_units {
        buf.extend_from_slice(&unit.to_le_bytes());
    }
    Ok(buf)
}

/// Parses a Win32 `CF_HDROP` `DROPFILES` byte buffer into `PathBuf` items (wide UTF-16LE or ANSI).
#[cfg(test)]
pub fn parse_dropfiles_bytes(bytes: &[u8]) -> Vec<PathBuf> {
    if bytes.len() < DROPFILES_HEADER_BYTES {
        return Vec::new();
    }
    let p_files = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let f_wide = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) != 0;
    if p_files < DROPFILES_HEADER_BYTES || p_files >= bytes.len() {
        return Vec::new();
    }

    let payload = &bytes[p_files..];
    let mut out = Vec::new();

    if f_wide {
        let (chunks, _) = payload.as_chunks::<2>();
        let mut units = Vec::with_capacity(chunks.len());
        for &[lo, hi] in chunks {
            units.push(u16::from_le_bytes([lo, hi]));
        }
        let mut start = 0usize;
        while start < units.len() && out.len() < MAX_CLIPBOARD_FILES {
            let rel_end = units[start..]
                .iter()
                .position(|&u| u == 0)
                .unwrap_or(units.len() - start);
            if rel_end == 0 {
                break;
            }
            let slice = &units[start..start + rel_end];
            #[cfg(windows)]
            let path = {
                use std::os::windows::ffi::OsStringExt;
                PathBuf::from(std::ffi::OsString::from_wide(slice))
            };
            #[cfg(not(windows))]
            let path = PathBuf::from(String::from_utf16_lossy(slice));
            out.push(path);
            start += rel_end + 1;
        }
    } else {
        let mut start = 0usize;
        while start < payload.len() && out.len() < MAX_CLIPBOARD_FILES {
            let rel_end = payload[start..]
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(payload.len() - start);
            if rel_end == 0 {
                break;
            }
            let s = String::from_utf8_lossy(&payload[start..start + rel_end]);
            out.push(PathBuf::from(s.into_owned()));
            start += rel_end + 1;
        }
    }

    out
}

/// Platform-independent anti-loop tracker preventing clipboard echo storms between host and viewer
/// across Text, ImagePng, and `CF_HDROP` Files payloads.
#[derive(Debug, Clone, Default)]
pub struct ClipboardTracker {
    last_hash: u64,
    last_seq: u32,
}

impl ClipboardTracker {
    pub fn new(initial_seq: u32, initial_text: Option<&str>) -> Self {
        let last_hash = initial_text.map_or(0, clipboard_hash);
        Self {
            last_hash,
            last_seq: initial_seq,
        }
    }

    /// Returns `Some(computed_hash)` if a remote clipboard update is new and should be written
    /// locally, or `None` if it duplicates the last observed clipboard hash.
    #[cfg(test)]
    pub fn should_apply_remote(
        &self,
        payload: &ClipboardPayload,
    ) -> Result<Option<u64>, ClipboardError> {
        payload.validate()?;
        let computed = payload.content_hash();
        let peer_hash = match payload {
            ClipboardPayload::Text { hash, .. }
            | ClipboardPayload::ImagePng { hash, .. }
            | ClipboardPayload::Files { hash, .. } => *hash,
        };
        if computed == self.last_hash || (peer_hash != 0 && peer_hash == self.last_hash) {
            return Ok(None);
        }
        Ok(Some(computed))
    }

    /// Returns `Some(hash)` if an inbound prepared clipboard item differs from the last hash.
    pub fn should_apply_prepared(&self, prepared: &PreparedRemoteClipboard) -> Option<u64> {
        let hash = match prepared {
            PreparedRemoteClipboard::Text { hash, .. }
            | PreparedRemoteClipboard::Image { hash, .. }
            | PreparedRemoteClipboard::Files { hash, .. } => *hash,
        };
        if hash == 0 || hash == self.last_hash {
            None
        } else {
            Some(hash)
        }
    }

    /// Records the hash and OS sequence number immediately after a remote update is applied.
    pub fn mark_applied(&mut self, hash: u64, new_seq: u32) {
        self.last_hash = hash;
        self.last_seq = new_seq;
    }

    /// Checks whether the OS sequence number changed since the previous poll.
    pub fn seq_changed(&self, current_seq: u32) -> bool {
        current_seq != self.last_seq
    }

    /// Processes a freshly read local clipboard string and returns a `ClipboardPayload` if it
    /// differs from the last known hash.
    #[cfg(test)]
    pub fn observe_local(
        &mut self,
        current_seq: u32,
        text: Option<String>,
    ) -> Option<ClipboardPayload> {
        self.last_seq = current_seq;
        let content = text?;
        if content.is_empty() || content.len() > MAX_CLIPBOARD_BYTES || content.contains('\0') {
            return None;
        }
        let hash = clipboard_hash(&content);
        if hash == self.last_hash {
            return None;
        }
        self.last_hash = hash;
        Some(ClipboardPayload::Text { hash, content })
    }

    /// Processes a `LocalReadOutcome`: on `Busy`, preserves `last_seq` and `last_hash` untouched so
    /// the caller automatically retries on the next focus / `Ctrl+V` / timer check.
    pub fn observe_local_outcome(
        &mut self,
        current_seq: u32,
        outcome: LocalReadOutcome,
    ) -> Option<LocalClipboardChange> {
        match outcome {
            LocalReadOutcome::Busy => None,
            LocalReadOutcome::EmptyOrUnsupported => {
                self.last_seq = current_seq;
                None
            }
            LocalReadOutcome::Changed(change) => {
                self.observe_local_change(current_seq, Some(change))
            }
        }
    }

    /// Processes a rich local clipboard snapshot (`Text`, `ImagePng`, `RawDib`, or `Files`) and
    /// suppresses duplicates via FNV-1a content hashing.
    pub fn observe_local_change(
        &mut self,
        current_seq: u32,
        change: Option<LocalClipboardChange>,
    ) -> Option<LocalClipboardChange> {
        self.last_seq = current_seq;
        let change = change?;
        let hash = match &change {
            LocalClipboardChange::Text(payload) => {
                if payload.validate().is_err() {
                    return None;
                }
                if let ClipboardPayload::Text { content, .. } = payload {
                    if content.is_empty() {
                        return None;
                    }
                }
                payload.content_hash()
            }
            LocalClipboardChange::Image(payload) => {
                if payload.validate().is_err() {
                    return None;
                }
                payload.content_hash()
            }
            LocalClipboardChange::RawDib { hash, dib_bytes } => {
                if dib_bytes.len() < 40 || dib_bytes.len() > MAX_DIB_INPUT_BYTES {
                    return None;
                }
                if *hash != 0 {
                    *hash
                } else {
                    compute_raw_dib_clipboard_hash(dib_bytes)
                }
            }
            LocalClipboardChange::Files { hash, paths } => {
                if paths.is_empty() || paths.len() > MAX_CLIPBOARD_FILES {
                    return None;
                }
                if *hash != 0 {
                    *hash
                } else {
                    compute_files_clipboard_hash(paths)
                }
            }
        };

        if hash == self.last_hash {
            return None;
        }
        self.last_hash = hash;
        Some(change)
    }
}

/// Prepares an inbound `ClipboardPayload` off the UI thread (decoding PNG -> 32bpp BGRA DIB via
/// Windows WIC when needed) so the viewer UI thread can commit it with its real `owner_hwnd` in
/// under 1 ms.
pub fn prepare_remote_clipboard(
    payload: ClipboardPayload,
) -> Result<Option<PreparedRemoteClipboard>, ClipboardError> {
    payload.validate()?;
    let computed_hash = payload.content_hash();
    match payload {
        ClipboardPayload::Text { content, .. } => Ok(Some(PreparedRemoteClipboard::Text {
            hash: computed_hash,
            content,
        })),
        ClipboardPayload::ImagePng { png_bytes, .. } => {
            let dib_bytes = png_to_dib_32bpp(&png_bytes)?;
            Ok(Some(PreparedRemoteClipboard::Image {
                hash: computed_hash,
                png_bytes,
                dib_bytes,
            }))
        }
        // Remote files are materialized by the `0x05` Ag-Sync stream and applied via
        // `apply_remote_files` once written to disk with verified SHA-256.
        ClipboardPayload::Files { .. } => Ok(None),
    }
}

/// Encodes raw `CF_DIB`/`CF_DIBV5` bytes into a validated `ClipboardPayload::ImagePng` via
/// Windows WIC off the UI thread.
pub fn encode_dib_to_clipboard_payload(dib_bytes: &[u8]) -> Result<ClipboardPayload, ClipboardError> {
    let (width, height, png_bytes) = dib_to_png(dib_bytes)?;
    let mut payload = ClipboardPayload::ImagePng {
        hash: 0,
        width,
        height,
        png_bytes,
    };
    let computed = payload.content_hash();
    if let ClipboardPayload::ImagePng { ref mut hash, .. } = payload {
        *hash = computed;
    }
    payload.validate()?;
    Ok(payload)
}

/// Stateful Win32 clipboard synchronizer with real owner `HWND`, RAII handle safety, Windows WIC
/// image conversion, `CF_HDROP` file clipboard support, and FNV-1a anti-loop hashing.
pub struct ClipboardSync {
    tracker: ClipboardTracker,
    owner_hwnd_raw: isize,
}

impl ClipboardSync {
    #[cfg(windows)]
    pub fn with_owner_hwnd(owner_hwnd: windows::Win32::Foundation::HWND) -> Self {
        let seq = current_clipboard_sequence();
        Self {
            tracker: ClipboardTracker::new(seq, None),
            owner_hwnd_raw: owner_hwnd.0 as isize,
        }
    }

    #[cfg(windows)]
    fn owner_hwnd(&self) -> windows::Win32::Foundation::HWND {
        windows::Win32::Foundation::HWND(self.owner_hwnd_raw as *mut std::ffi::c_void)
    }

    /// Reads the initial local clipboard on session connect: pushes existing Text or Image so
    /// `Ctrl+C` before opening Velox -> `Ctrl+V` works immediately, while suppressing unexpected
    /// auto-uploads of stale pre-existing `CF_HDROP` file selections.
    pub fn sync_initial_on_connect(&mut self) -> Option<LocalClipboardChange> {
        let seq = current_clipboard_sequence();
        #[cfg(windows)]
        let outcome = read_local_clipboard(self.owner_hwnd());
        #[cfg(not(windows))]
        let outcome = LocalReadOutcome::EmptyOrUnsupported;

        match outcome {
            LocalReadOutcome::Changed(LocalClipboardChange::Files { hash, .. }) => {
                // Record hash + seq so stale pre-connect file selection is not auto-uploaded.
                self.tracker.mark_applied(hash, seq);
                None
            }
            other => self.tracker.observe_local_outcome(seq, other),
        }
    }

    /// Applies a pre-decoded remote clipboard update (`Text`, `Image`, or `Files`) on the UI
    /// thread using the real viewer `owner_hwnd`.
    pub fn apply_prepared_remote(
        &mut self,
        prepared: &PreparedRemoteClipboard,
    ) -> Result<bool, ClipboardError> {
        if let PreparedRemoteClipboard::Files { paths, .. } = prepared {
            return self.apply_remote_files(paths);
        }
        let Some(hash) = self.tracker.should_apply_prepared(prepared) else {
            return Ok(false);
        };
        match prepared {
            PreparedRemoteClipboard::Text { content, .. } => {
                #[cfg(windows)]
                write_clipboard_text_with_owner(content, self.owner_hwnd())?;
                #[cfg(not(windows))]
                write_clipboard_text(content)?;
            }
            PreparedRemoteClipboard::Image {
                png_bytes,
                dib_bytes,
                ..
            } => {
                #[cfg(windows)]
                write_clipboard_image_with_owner(png_bytes, dib_bytes, self.owner_hwnd())?;
                #[cfg(not(windows))]
                {
                    let _ = (png_bytes, dib_bytes);
                    return Err(ClipboardError::UnsupportedPlatform);
                }
            }
            PreparedRemoteClipboard::Files { .. } => unreachable!(),
        }
        self.tracker
            .mark_applied(hash, current_clipboard_sequence());
        Ok(true)
    }

    /// Writes received local file paths to Windows clipboard (`CF_HDROP`) using `owner_hwnd` and
    /// records anti-loop hash/sequence state so the files do not bounce back to the Host.
    pub fn apply_remote_files(&mut self, paths: &[PathBuf]) -> Result<bool, ClipboardError> {
        let valid: Vec<PathBuf> = paths
            .iter()
            .filter(|p| !p.as_os_str().is_empty())
            .take(MAX_CLIPBOARD_FILES)
            .cloned()
            .collect();
        if valid.is_empty() {
            return Ok(false);
        }
        let hash = compute_files_clipboard_hash(&valid);
        let prepared = PreparedRemoteClipboard::Files {
            hash,
            paths: valid.clone(),
        };
        let Some(apply_hash) = self.tracker.should_apply_prepared(&prepared) else {
            return Ok(false);
        };
        #[cfg(windows)]
        write_clipboard_files(&valid, self.owner_hwnd())?;
        #[cfg(not(windows))]
        return Err(ClipboardError::UnsupportedPlatform);
        #[cfg(windows)]
        {
            self.tracker
                .mark_applied(apply_hash, current_clipboard_sequence());
            Ok(true)
        }
    }

    /// Fast-path check + read for any local clipboard change (`Files`, `Text`, `Image`, or `RawDib`).
    ///
    /// When `allow_files == false` (e.g. background `WM_CLIPBOARDUPDATE` while the viewer does not
    /// have focus), `CF_HDROP` selections are intentionally deferred without advancing `last_seq`
    /// so copying large files locally in Explorer never wastes network bandwidth until the user
    /// actually switches into the Viewer (`WM_SETFOCUS`) or presses `Ctrl+V`.
    /// When `OpenClipboard` is temporarily busy, `last_seq` is NEVER advanced so the next trigger
    /// retries cleanly without dropping a `Ctrl+C`.
    pub fn poll_local_change(&mut self, allow_files: bool) -> Option<LocalClipboardChange> {
        let seq = current_clipboard_sequence();
        if !self.tracker.seq_changed(seq) {
            return None;
        }
        #[cfg(windows)]
        if !allow_files && is_files_format_available() {
            return None;
        }
        #[cfg(not(windows))]
        let _ = allow_files;

        #[cfg(windows)]
        let outcome = read_local_clipboard(self.owner_hwnd());
        #[cfg(not(windows))]
        let outcome = LocalReadOutcome::EmptyOrUnsupported;

        self.tracker.observe_local_outcome(seq, outcome)
    }
}

/// Pure privacy gate used by `is_clipboard_sensitive_locked` to decide whether the current
/// Windows clipboard item was marked concealed/sensitive by a password manager
/// (Bitwarden, 1Password, KeePass/KeePassXC, Windows Hello).
#[cfg(any(windows, test))]
pub(crate) fn should_skip_sensitive_clipboard(
    has_exclude_from_monitor: bool,
    has_viewer_ignore: bool,
    can_include_in_history_dword: Option<u32>,
    can_upload_to_cloud_dword: Option<u32>,
) -> bool {
    has_exclude_from_monitor
        || has_viewer_ignore
        || can_include_in_history_dword == Some(0)
        || can_upload_to_cloud_dword == Some(0)
}

/// Fail-closed DWORD resolver for optional Windows privacy formats
/// (`CanIncludeInClipboardHistory`, `CanUploadToCloudClipboard`):
/// if the format is present on the clipboard (`available == true`) but its DWORD payload
/// cannot be read (`None`), defaults to `Some(0)` so sensitive content is blocked.
#[cfg(any(windows, test))]
pub(crate) fn resolve_privacy_dword_fail_closed(
    format_available: bool,
    read_value: Option<u32>,
) -> Option<u32> {
    if format_available {
        Some(read_value.unwrap_or(0))
    } else {
        None
    }
}

#[cfg(windows)]
mod win_impl {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use std::sync::OnceLock;
    use std::thread;
    use std::time::Duration;

    use velox_core::audio::clipboard_hash;
    use velox_core::protocol::{
        ClipboardPayload, MAX_CLIPBOARD_BYTES, MAX_CLIPBOARD_FILES, MAX_CLIPBOARD_IMAGE_BYTES,
        MAX_CLIPBOARD_IMAGE_DIMENSION,
    };
    use windows::core::{PCWSTR, w};
    use windows::Win32::Foundation::{
        GlobalFree, HANDLE, HGLOBAL, HWND, RPC_E_CHANGED_MODE, S_FALSE, S_OK,
    };
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
        IWICBitmapFrameEncode, IWICImagingFactory, WICBitmapDitherTypeNone,
        WICBitmapEncoderNoCache, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
    };
    use windows::Win32::System::Com::StructuredStorage::{
        CreateStreamOnHGlobal, GetHGlobalFromStream,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, STATFLAG_NONAME, STATSTG,
    };
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
        IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
    };
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

    use super::{
        build_bmp_from_dib, compute_files_clipboard_hash, compute_raw_dib_clipboard_hash,
        encode_dropfiles_bytes, parse_png_dimensions, resolve_privacy_dword_fail_closed,
        should_skip_sensitive_clipboard, trim_png_to_iend, ClipboardError, LocalClipboardChange,
        LocalReadOutcome, MAX_DECODED_BGRA_BYTES, MAX_DIB_INPUT_BYTES, PNG_MAGIC,
    };

    const CF_DIB: u32 = 8;
    const CF_UNICODETEXT: u32 = 13;
    const CF_HDROP: u32 = 15;
    const CF_DIBV5: u32 = 17;
    const DROPEFFECT_COPY: u32 = 1;
    const OPEN_RETRIES: usize = 6;
    const OPEN_RETRY_BACKOFF_MS: u64 = 5;

    static CF_PNG_FORMAT: OnceLock<u32> = OnceLock::new();
    static CF_PREFERRED_DROPEFFECT_FORMAT: OnceLock<u32> = OnceLock::new();
    /// Cached Win32 registered clipboard format IDs used by Windows password managers
    /// (Bitwarden, 1Password, KeePass, KeePassXC, Windows Hello) to mark secrets private.
    /// Layout: `[ExcludeClipboardContentFromMonitorProcessing, Clipboard Viewer Ignore, CanIncludeInClipboardHistory, CanUploadToCloudClipboard]`.
    static SENSITIVE_CLIPBOARD_FORMATS: OnceLock<Vec<u32>> = OnceLock::new();

    fn png_clipboard_format() -> u32 {
        *CF_PNG_FORMAT.get_or_init(|| {
            // SAFETY: Static NUL-terminated UTF-16 string `"PNG"`.
            unsafe { RegisterClipboardFormatW(PCWSTR::from_raw(w!("PNG").as_ptr())) }
        })
    }

    fn preferred_drop_effect_format() -> u32 {
        *CF_PREFERRED_DROPEFFECT_FORMAT.get_or_init(|| {
            // SAFETY: Static NUL-terminated UTF-16 string `"Preferred DropEffect"`.
            unsafe {
                RegisterClipboardFormatW(PCWSTR::from_raw(w!("Preferred DropEffect").as_ptr()))
            }
        })
    }

    fn sensitive_clipboard_formats() -> &'static [u32] {
        SENSITIVE_CLIPBOARD_FORMATS
            .get_or_init(|| {
                // SAFETY: `RegisterClipboardFormatW` is thread-safe and idempotent across the session.
                let cf_exclude_monitor = unsafe {
                    RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"))
                };
                let cf_viewer_ignore =
                    unsafe { RegisterClipboardFormatW(w!("Clipboard Viewer Ignore")) };
                let cf_can_include_history =
                    unsafe { RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")) };
                let cf_can_upload_cloud =
                    unsafe { RegisterClipboardFormatW(w!("CanUploadToCloudClipboard")) };
                vec![
                    cf_exclude_monitor,
                    cf_viewer_ignore,
                    cf_can_include_history,
                    cf_can_upload_cloud,
                ]
            })
            .as_slice()
    }

    #[cfg(test)]
    pub(super) fn test_sensitive_clipboard_formats() -> &'static [u32] {
        sensitive_clipboard_formats()
    }

    /// Reads a 4-byte little-endian `DWORD` clipboard payload while the clipboard is already open.
    fn read_dword_while_open(fmt: u32) -> Option<u32> {
        if fmt == 0 {
            return None;
        }
        // SAFETY: Caller holds an active `OpenClipboard` lock on this thread.
        let handle = unsafe { GetClipboardData(fmt) }.ok()?;
        let hglobal = HGLOBAL(handle.0);
        if hglobal.is_invalid() {
            return None;
        }
        let byte_len = unsafe { GlobalSize(hglobal) };
        if byte_len < 4 {
            return None;
        }
        let ptr = unsafe { GlobalLock(hglobal) };
        if ptr.is_null() {
            return None;
        }
        let _lock = GlobalLockGuard(hglobal);
        // SAFETY: `GlobalLock` pins `hglobal` for at least 4 bytes while `_lock` lives.
        let bytes = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), 4) };
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    /// Returns `true` when the currently open Windows clipboard contains a password-manager
    /// privacy marker (`ExcludeClipboardContentFromMonitorProcessing`, `Clipboard Viewer Ignore`,
    /// `CanIncludeInClipboardHistory == 0`, or `CanUploadToCloudClipboard == 0`), so local secrets
    /// are never sent to the remote PC.
    ///
    /// Precondition: caller already holds an open Win32 clipboard lock (`OpenClipboard`).
    pub(super) fn is_clipboard_sensitive_locked() -> bool {
        let fmts = sensitive_clipboard_formats();
        let cf_exclude_monitor = fmts.first().copied().unwrap_or(0);
        let cf_viewer_ignore = fmts.get(1).copied().unwrap_or(0);
        let cf_can_include_history = fmts.get(2).copied().unwrap_or(0);
        let cf_can_upload_cloud = fmts.get(3).copied().unwrap_or(0);

        let has_exclude = cf_exclude_monitor != 0
            && unsafe { IsClipboardFormatAvailable(cf_exclude_monitor) }.is_ok();
        let has_viewer_ignore = cf_viewer_ignore != 0
            && unsafe { IsClipboardFormatAvailable(cf_viewer_ignore) }.is_ok();
        let has_can_include_history = cf_can_include_history != 0
            && unsafe { IsClipboardFormatAvailable(cf_can_include_history) }.is_ok();
        let can_include_history = resolve_privacy_dword_fail_closed(
            has_can_include_history,
            if has_can_include_history {
                read_dword_while_open(cf_can_include_history)
            } else {
                None
            },
        );
        let has_can_upload_cloud = cf_can_upload_cloud != 0
            && unsafe { IsClipboardFormatAvailable(cf_can_upload_cloud) }.is_ok();
        let can_upload_cloud = resolve_privacy_dword_fail_closed(
            has_can_upload_cloud,
            if has_can_upload_cloud {
                read_dword_while_open(cf_can_upload_cloud)
            } else {
                None
            },
        );

        should_skip_sensitive_clipboard(
            has_exclude,
            has_viewer_ignore,
            can_include_history,
            can_upload_cloud,
        )
    }

    struct ComGuard {
        should_uninit: bool,
    }

    impl ComGuard {
        fn enter() -> Result<Self, ClipboardError> {
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            if hr == S_OK || hr == S_FALSE {
                Ok(Self {
                    should_uninit: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self {
                    should_uninit: false,
                })
            } else {
                Err(ClipboardError::Win32 {
                    op: "CoInitializeEx",
                    detail: format!("{hr:?}"),
                })
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    struct ClipboardGuard;

    impl ClipboardGuard {
        fn open(owner_hwnd: HWND) -> Result<Self, ClipboardError> {
            let mut last_err = None;
            for attempt in 0..OPEN_RETRIES {
                // SAFETY: Opens the system clipboard using the viewer's real owner `HWND`.
                match unsafe { OpenClipboard(owner_hwnd) } {
                    Ok(()) => return Ok(Self),
                    Err(err) => {
                        last_err = Some(err.to_string());
                        if attempt + 1 < OPEN_RETRIES {
                            thread::sleep(Duration::from_millis(OPEN_RETRY_BACKOFF_MS));
                        }
                    }
                }
            }
            Err(ClipboardError::Win32 {
                op: "OpenClipboard",
                detail: last_err.unwrap_or_else(|| "clipboard busy".to_owned()),
            })
        }
    }

    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            // SAFETY: Matches the successful `OpenClipboard` call.
            let _ = unsafe { CloseClipboard() };
        }
    }

    struct GlobalLockGuard(HGLOBAL);

    impl Drop for GlobalLockGuard {
        fn drop(&mut self) {
            // SAFETY: Matches the prior `GlobalLock` call.
            let _ = unsafe { GlobalUnlock(self.0) };
        }
    }

    struct OwnedHGlobal {
        handle: HGLOBAL,
        owned: bool,
    }

    impl OwnedHGlobal {
        fn from_bytes(bytes: &[u8]) -> Result<Self, ClipboardError> {
            let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) }.map_err(|err| {
                ClipboardError::Win32 {
                    op: "GlobalAlloc",
                    detail: err.to_string(),
                }
            })?;
            let owned = Self {
                handle: hglobal,
                owned: true,
            };
            let ptr = unsafe { GlobalLock(owned.handle) };
            if ptr.is_null() {
                return Err(ClipboardError::Win32 {
                    op: "GlobalLock",
                    detail: "returned null pointer".to_owned(),
                });
            }
            let _lock = GlobalLockGuard(owned.handle);
            // SAFETY: `owned.handle` was allocated with `bytes.len()` bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
            }
            Ok(owned)
        }
    }

    impl Drop for OwnedHGlobal {
        fn drop(&mut self) {
            if self.owned && !self.handle.is_invalid() {
                // SAFETY: Releases global memory if ownership was not transferred to the clipboard.
                let _ = unsafe { GlobalFree(self.handle) };
            }
        }
    }

    pub fn current_clipboard_sequence() -> u32 {
        // SAFETY: Pure read-only Win32 query returning the clipboard modification counter.
        unsafe { GetClipboardSequenceNumber() }
    }

    pub fn is_files_format_available() -> bool {
        // SAFETY: Pure read-only Win32 query that does not open or lock the clipboard.
        unsafe { IsClipboardFormatAvailable(CF_HDROP) }.is_ok()
    }

    fn read_clipboard_bytes_locked(format: u32, max_bytes: usize) -> Option<Vec<u8>> {
        let handle = unsafe { GetClipboardData(format) }.ok()?;
        let hglobal = HGLOBAL(handle.0);
        if hglobal.is_invalid() {
            return None;
        }
        let size = unsafe { GlobalSize(hglobal) };
        if size == 0 || size > max_bytes {
            return None;
        }
        let ptr = unsafe { GlobalLock(hglobal) };
        if ptr.is_null() {
            return None;
        }
        let _lock = GlobalLockGuard(hglobal);
        // SAFETY: `GlobalLock` pins `hglobal` for at least `size` bytes while `_lock` lives.
        let slice = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), size) };
        Some(slice.to_vec())
    }

    fn read_clipboard_files_locked() -> Option<Vec<PathBuf>> {
        let handle = unsafe { GetClipboardData(CF_HDROP) }.ok()?;
        let hdrop = HDROP(handle.0);
        if hdrop.is_invalid() {
            return None;
        }
        // NOTE: Never call `DragFinish` on an `HDROP` obtained from `GetClipboardData`.
        let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
        if count == 0 {
            return None;
        }
        let capped = (count as usize).min(MAX_CLIPBOARD_FILES);
        let mut out = Vec::with_capacity(capped);
        for idx in 0..capped {
            let needed = unsafe { DragQueryFileW(hdrop, idx as u32, None) } as usize;
            if needed == 0 || needed > 32_768 {
                continue;
            }
            let mut buf = vec![0u16; needed + 1];
            let written = unsafe { DragQueryFileW(hdrop, idx as u32, Some(&mut buf)) } as usize;
            if written > 0 && written <= buf.len() {
                let path = PathBuf::from(OsString::from_wide(&buf[..written]));
                if !path.as_os_str().is_empty() {
                    out.push(path);
                }
            }
        }
        if out.is_empty() {
            None
        } else {
            Some(out)
        }
    }

    fn read_clipboard_text_locked() -> Option<String> {
        let handle = unsafe { GetClipboardData(CF_UNICODETEXT) }.ok()?;
        let hglobal = HGLOBAL(handle.0);
        if hglobal.is_invalid() {
            return None;
        }
        let byte_len = unsafe { GlobalSize(hglobal) };
        if byte_len < 2 {
            return None;
        }
        let max_bytes = (MAX_CLIPBOARD_BYTES + 1) * 4;
        let capped_bytes = byte_len.min(max_bytes);
        let u16_len = capped_bytes / 2;

        let ptr = unsafe { GlobalLock(hglobal) };
        if ptr.is_null() {
            return None;
        }
        let _lock = GlobalLockGuard(hglobal);
        // SAFETY: `GlobalLock` pins `hglobal` for at least `capped_bytes` bytes while `_lock` lives.
        let units = unsafe { std::slice::from_raw_parts(ptr.cast::<u16>(), u16_len) };
        let nul_pos = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        let text = String::from_utf16_lossy(&units[..nul_pos]);
        if text.is_empty() || text.len() > MAX_CLIPBOARD_BYTES || text.contains('\0') {
            None
        } else {
            Some(text)
        }
    }

    /// Converts a Win32 `CF_DIB`/`CF_DIBV5` byte buffer into lossless PNG via Windows WIC.
    pub fn dib_to_png(dib: &[u8]) -> Result<(u32, u32, Vec<u8>), ClipboardError> {
        let bmp = build_bmp_from_dib(dib).ok_or(ClipboardError::InvalidImage)?;
        let _com = ComGuard::enter()?;

        unsafe {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(
                    |err| ClipboardError::Win32 {
                        op: "CoCreateInstance(WICImagingFactory)",
                        detail: err.to_string(),
                    },
                )?;
            let in_stream = factory.CreateStream().map_err(|err| ClipboardError::Win32 {
                op: "WIC::CreateStream",
                detail: err.to_string(),
            })?;
            in_stream
                .InitializeFromMemory(&bmp)
                .map_err(|err| ClipboardError::Win32 {
                    op: "WICStream::InitializeFromMemory",
                    detail: err.to_string(),
                })?;
            let decoder = factory
                .CreateDecoderFromStream(&in_stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
                .map_err(|err| ClipboardError::Win32 {
                    op: "WIC::CreateDecoderFromStream(BMP)",
                    detail: err.to_string(),
                })?;
            let frame = decoder.GetFrame(0).map_err(|err| ClipboardError::Win32 {
                op: "WICDecoder::GetFrame",
                detail: err.to_string(),
            })?;
            let mut width = 0u32;
            let mut height = 0u32;
            frame
                .GetSize(&mut width, &mut height)
                .map_err(|err| ClipboardError::Win32 {
                    op: "WICFrame::GetSize",
                    detail: err.to_string(),
                })?;
            if width == 0
                || height == 0
                || width > MAX_CLIPBOARD_IMAGE_DIMENSION
                || height > MAX_CLIPBOARD_IMAGE_DIMENSION
            {
                return Err(ClipboardError::InvalidImage);
            }
            let bgra_bytes = u64::from(width)
                .saturating_mul(u64::from(height))
                .saturating_mul(4);
            if bgra_bytes > MAX_DECODED_BGRA_BYTES {
                return Err(ClipboardError::InvalidImage);
            }

            let converter =
                factory
                    .CreateFormatConverter()
                    .map_err(|err| ClipboardError::Win32 {
                        op: "WIC::CreateFormatConverter",
                        detail: err.to_string(),
                    })?;
            converter
                .Initialize(
                    &frame,
                    &GUID_WICPixelFormat32bppBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .map_err(|err| ClipboardError::Win32 {
                    op: "WICFormatConverter::Initialize",
                    detail: err.to_string(),
                })?;

            let out_stream =
                CreateStreamOnHGlobal(HGLOBAL::default(), true).map_err(|err| {
                    ClipboardError::Win32 {
                        op: "CreateStreamOnHGlobal",
                        detail: err.to_string(),
                    }
                })?;
            let encoder = factory
                .CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())
                .map_err(|err| ClipboardError::Win32 {
                    op: "WIC::CreateEncoder(PNG)",
                    detail: err.to_string(),
                })?;
            encoder
                .Initialize(&out_stream, WICBitmapEncoderNoCache)
                .map_err(|err| ClipboardError::Win32 {
                    op: "WICEncoder::Initialize",
                    detail: err.to_string(),
                })?;

            let mut frame_enc_opt: Option<IWICBitmapFrameEncode> = None;
            encoder
                .CreateNewFrame(&mut frame_enc_opt, std::ptr::null_mut())
                .map_err(|err| ClipboardError::Win32 {
                    op: "WICEncoder::CreateNewFrame",
                    detail: err.to_string(),
                })?;
            let frame_enc = frame_enc_opt.ok_or(ClipboardError::InvalidImage)?;
            frame_enc
                .Initialize(None)
                .map_err(|err| ClipboardError::Win32 {
                    op: "WICFrameEncode::Initialize",
                    detail: err.to_string(),
                })?;
            frame_enc
                .SetSize(width, height)
                .map_err(|err| ClipboardError::Win32 {
                    op: "WICFrameEncode::SetSize",
                    detail: err.to_string(),
                })?;
            let mut target_fmt = GUID_WICPixelFormat32bppBGRA;
            frame_enc
                .SetPixelFormat(&mut target_fmt)
                .map_err(|err| ClipboardError::Win32 {
                    op: "WICFrameEncode::SetPixelFormat",
                    detail: err.to_string(),
                })?;
            frame_enc
                .WriteSource(&converter, std::ptr::null())
                .map_err(|err| ClipboardError::Win32 {
                    op: "WICFrameEncode::WriteSource",
                    detail: err.to_string(),
                })?;
            frame_enc
                .Commit()
                .map_err(|err| ClipboardError::Win32 {
                    op: "WICFrameEncode::Commit",
                    detail: err.to_string(),
                })?;
            encoder.Commit().map_err(|err| ClipboardError::Win32 {
                op: "WICEncoder::Commit",
                detail: err.to_string(),
            })?;

            let mut stat = STATSTG::default();
            out_stream
                .Stat(&mut stat, STATFLAG_NONAME)
                .map_err(|err| ClipboardError::Win32 {
                    op: "IStream::Stat",
                    detail: err.to_string(),
                })?;
            let exact_len = usize::try_from(stat.cbSize).map_err(|_| ClipboardError::InvalidImage)?;
            if exact_len < PNG_MAGIC.len() || exact_len > MAX_CLIPBOARD_IMAGE_BYTES {
                return Err(ClipboardError::InvalidImage);
            }

            let hglobal = GetHGlobalFromStream(&out_stream).map_err(|err| ClipboardError::Win32 {
                op: "GetHGlobalFromStream",
                detail: err.to_string(),
            })?;
            let alloc_len = GlobalSize(hglobal);
            if alloc_len < exact_len {
                return Err(ClipboardError::InvalidImage);
            }
            let ptr = GlobalLock(hglobal);
            if ptr.is_null() {
                return Err(ClipboardError::Win32 {
                    op: "GlobalLock(WIC PNG)",
                    detail: "returned null pointer".to_owned(),
                });
            }
            let _lock = GlobalLockGuard(hglobal);
            let png_bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), exact_len).to_vec();
            if !png_bytes.starts_with(PNG_MAGIC) {
                return Err(ClipboardError::InvalidImage);
            }
            Ok((width, height, png_bytes))
        }
    }

    /// Decodes a PNG byte slice into a standard bottom-up 32bpp BGRA `CF_DIB` buffer via Windows WIC.
    pub fn png_to_dib_32bpp(png_bytes: &[u8]) -> Result<Vec<u8>, ClipboardError> {
        let (hdr_w, hdr_h) = parse_png_dimensions(png_bytes).ok_or(ClipboardError::InvalidImage)?;
        let expected_bgra = u64::from(hdr_w)
            .saturating_mul(u64::from(hdr_h))
            .saturating_mul(4);
        if expected_bgra == 0 || expected_bgra > MAX_DECODED_BGRA_BYTES {
            return Err(ClipboardError::InvalidImage);
        }

        let _com = ComGuard::enter()?;
        unsafe {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(
                    |err| ClipboardError::Win32 {
                        op: "CoCreateInstance(WICImagingFactory)",
                        detail: err.to_string(),
                    },
                )?;
            let in_stream = factory.CreateStream().map_err(|err| ClipboardError::Win32 {
                op: "WIC::CreateStream",
                detail: err.to_string(),
            })?;
            in_stream
                .InitializeFromMemory(png_bytes)
                .map_err(|err| ClipboardError::Win32 {
                    op: "WICStream::InitializeFromMemory(PNG)",
                    detail: err.to_string(),
                })?;
            let decoder = factory
                .CreateDecoderFromStream(&in_stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
                .map_err(|err| ClipboardError::Win32 {
                    op: "WIC::CreateDecoderFromStream(PNG)",
                    detail: err.to_string(),
                })?;
            let frame = decoder.GetFrame(0).map_err(|err| ClipboardError::Win32 {
                op: "WICDecoder::GetFrame(PNG)",
                detail: err.to_string(),
            })?;
            let mut width = 0u32;
            let mut height = 0u32;
            frame
                .GetSize(&mut width, &mut height)
                .map_err(|err| ClipboardError::Win32 {
                    op: "WICFrame::GetSize(PNG)",
                    detail: err.to_string(),
                })?;
            if width == 0
                || height == 0
                || width > MAX_CLIPBOARD_IMAGE_DIMENSION
                || height > MAX_CLIPBOARD_IMAGE_DIMENSION
            {
                return Err(ClipboardError::InvalidImage);
            }
            let pixel_bytes_u64 = u64::from(width)
                .saturating_mul(u64::from(height))
                .saturating_mul(4);
            if pixel_bytes_u64 > MAX_DECODED_BGRA_BYTES {
                return Err(ClipboardError::InvalidImage);
            }
            let stride = width.checked_mul(4).ok_or(ClipboardError::InvalidImage)?;
            let pixel_bytes =
                usize::try_from(pixel_bytes_u64).map_err(|_| ClipboardError::InvalidImage)?;

            let converter =
                factory
                    .CreateFormatConverter()
                    .map_err(|err| ClipboardError::Win32 {
                        op: "WIC::CreateFormatConverter(PNG)",
                        detail: err.to_string(),
                    })?;
            converter
                .Initialize(
                    &frame,
                    &GUID_WICPixelFormat32bppBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .map_err(|err| ClipboardError::Win32 {
                    op: "WICFormatConverter::Initialize(PNG)",
                    detail: err.to_string(),
                })?;

            let mut top_down = vec![0u8; pixel_bytes];
            converter
                .CopyPixels(std::ptr::null(), stride, &mut top_down)
                .map_err(|err| ClipboardError::Win32 {
                    op: "WICFormatConverter::CopyPixels",
                    detail: err.to_string(),
                })?;

            // Build standard bottom-up 32bpp BI_RGB BITMAPINFOHEADER (40 bytes) + pixel rows.
            let mut dib = Vec::with_capacity(40 + pixel_bytes);
            dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
            dib.extend_from_slice(&(width as i32).to_le_bytes()); // biWidth
            dib.extend_from_slice(&(height as i32).to_le_bytes()); // biHeight (>0 = bottom-up)
            dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
            dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
            dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
            dib.extend_from_slice(&(pixel_bytes as u32).to_le_bytes()); // biSizeImage
            dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
            dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
            dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
            dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

            let row_bytes = stride as usize;
            for y in (0..height as usize).rev() {
                let start = y * row_bytes;
                dib.extend_from_slice(&top_down[start..start + row_bytes]);
            }
            Ok(dib)
        }
    }

    /// Reads the current local clipboard with priority:
    /// 1. `CF_HDROP` (File Explorer `Ctrl+C`)
    /// 2. `CF_UNICODETEXT` (up to 2 MiB)
    /// 3. Registered `"PNG"` format (zero-reencode fast path, up to 8 MiB)
    /// 4. `CF_DIBV5` / `CF_DIB` copied raw in `< 1 ms` so WIC PNG encoding runs off the UI thread.
    ///
    /// Returns [`LocalReadOutcome::Busy`] when `OpenClipboard` fails due to contention so callers
    /// preserve `last_seq` and retry automatically.
    pub fn read_local_clipboard(owner_hwnd: HWND) -> LocalReadOutcome {
        let cf_png = png_clipboard_format();
        let has_files = unsafe { IsClipboardFormatAvailable(CF_HDROP) }.is_ok();
        let has_text = unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) }.is_ok();
        let has_png = cf_png != 0 && unsafe { IsClipboardFormatAvailable(cf_png) }.is_ok();
        let has_dibv5 = unsafe { IsClipboardFormatAvailable(CF_DIBV5) }.is_ok();
        let has_dib = unsafe { IsClipboardFormatAvailable(CF_DIB) }.is_ok();

        if !has_files && !has_text && !has_png && !has_dibv5 && !has_dib {
            return LocalReadOutcome::EmptyOrUnsupported;
        }

        // Hold the OS clipboard lock ONLY long enough to copy bytes out.
        let _guard = match ClipboardGuard::open(owner_hwnd) {
            Ok(g) => g,
            Err(_) => return LocalReadOutcome::Busy,
        };

        // Password-Manager Safe Clipboard: silently skip sensitive items before reading any data.
        if is_clipboard_sensitive_locked() {
            return LocalReadOutcome::EmptyOrUnsupported;
        }

        if has_files {
            if let Some(paths) = read_clipboard_files_locked() {
                let hash = compute_files_clipboard_hash(&paths);
                return LocalReadOutcome::Changed(LocalClipboardChange::Files { hash, paths });
            }
        }

        if has_text {
            if let Some(content) = read_clipboard_text_locked() {
                let hash = clipboard_hash(&content);
                return LocalReadOutcome::Changed(LocalClipboardChange::Text(
                    ClipboardPayload::Text { hash, content },
                ));
            }
        }

        if has_png {
            if let Some(raw_png) = read_clipboard_bytes_locked(cf_png, MAX_CLIPBOARD_IMAGE_BYTES) {
                let png_bytes = trim_png_to_iend(&raw_png).to_vec();
                if let Some((width, height)) = parse_png_dimensions(&png_bytes) {
                    let mut payload = ClipboardPayload::ImagePng {
                        hash: 0,
                        width,
                        height,
                        png_bytes,
                    };
                    let computed = payload.content_hash();
                    if let ClipboardPayload::ImagePng { ref mut hash, .. } = payload {
                        *hash = computed;
                    }
                    return LocalReadOutcome::Changed(LocalClipboardChange::Image(payload));
                }
            }
        }

        let mut raw_dib = None;
        if has_dibv5 {
            raw_dib = read_clipboard_bytes_locked(CF_DIBV5, MAX_DIB_INPUT_BYTES);
        }
        if raw_dib.is_none() && has_dib {
            raw_dib = read_clipboard_bytes_locked(CF_DIB, MAX_DIB_INPUT_BYTES);
        }
        if let Some(dib_bytes) = raw_dib {
            if dib_bytes.len() >= 40 {
                let hash = compute_raw_dib_clipboard_hash(&dib_bytes);
                return LocalReadOutcome::Changed(LocalClipboardChange::RawDib { hash, dib_bytes });
            }
        }

        LocalReadOutcome::EmptyOrUnsupported
    }

    pub fn write_clipboard_text_with_owner(
        text: &str,
        owner_hwnd: HWND,
    ) -> Result<(), ClipboardError> {
        if text.len() > MAX_CLIPBOARD_BYTES || text.contains('\0') {
            return Err(ClipboardError::InvalidText);
        }

        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let byte_len = wide.len().checked_mul(2).ok_or(ClipboardError::InvalidText)?;

        let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE, byte_len) }.map_err(|err| {
            ClipboardError::Win32 {
                op: "GlobalAlloc",
                detail: err.to_string(),
            }
        })?;
        let mut owned = OwnedHGlobal {
            handle: hglobal,
            owned: true,
        };

        {
            let ptr = unsafe { GlobalLock(owned.handle) };
            if ptr.is_null() {
                return Err(ClipboardError::Win32 {
                    op: "GlobalLock",
                    detail: "returned null pointer".to_owned(),
                });
            }
            let _lock = GlobalLockGuard(owned.handle);
            // SAFETY: `owned.handle` was allocated with `byte_len` bytes (`wide.len() * 2`).
            unsafe {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr.cast::<u16>(), wide.len());
            }
        }

        let _clip = ClipboardGuard::open(owner_hwnd)?;
        unsafe { EmptyClipboard() }.map_err(|err| ClipboardError::Win32 {
            op: "EmptyClipboard",
            detail: err.to_string(),
        })?;

        unsafe { SetClipboardData(CF_UNICODETEXT, HANDLE(owned.handle.0)) }.map_err(|err| {
            ClipboardError::Win32 {
                op: "SetClipboardData(CF_UNICODETEXT)",
                detail: err.to_string(),
            }
        })?;

        owned.owned = false;
        Ok(())
    }

    /// Writes BOTH registered `"PNG"` and `CF_DIB` formats atomically to the Windows clipboard
    /// using the real `owner_hwnd` so every Windows app (Discord, Paint, Word, Chrome, Photoshop)
    /// pastes the image seamlessly with transparency or RGB fidelity.
    pub fn write_clipboard_image_with_owner(
        png_bytes: &[u8],
        dib_bytes: &[u8],
        owner_hwnd: HWND,
    ) -> Result<(), ClipboardError> {
        if png_bytes.is_empty()
            || png_bytes.len() > MAX_CLIPBOARD_IMAGE_BYTES
            || dib_bytes.len() < 40
        {
            return Err(ClipboardError::InvalidImage);
        }
        let cf_png = png_clipboard_format();
        let mut owned_dib = OwnedHGlobal::from_bytes(dib_bytes)?;
        let mut owned_png = if cf_png != 0 {
            Some(OwnedHGlobal::from_bytes(png_bytes)?)
        } else {
            None
        };

        let _clip = ClipboardGuard::open(owner_hwnd)?;
        unsafe { EmptyClipboard() }.map_err(|err| ClipboardError::Win32 {
            op: "EmptyClipboard",
            detail: err.to_string(),
        })?;

        if let Some(ref mut png_mem) = owned_png {
            if unsafe { SetClipboardData(cf_png, HANDLE(png_mem.handle.0)) }.is_ok() {
                png_mem.owned = false;
            }
        }

        unsafe { SetClipboardData(CF_DIB, HANDLE(owned_dib.handle.0)) }.map_err(|err| {
            ClipboardError::Win32 {
                op: "SetClipboardData(CF_DIB)",
                detail: err.to_string(),
            }
        })?;
        owned_dib.owned = false;
        Ok(())
    }

    /// Writes local file paths to the Windows clipboard as UTF-16 `CF_HDROP` (`DROPFILES`)
    /// alongside `"Preferred DropEffect" = DROPEFFECT_COPY (1)` in the same `OpenClipboard`
    /// transaction, enabling native `Ctrl+V` copy-paste in File Explorer and desktop apps.
    pub fn write_clipboard_files(paths: &[PathBuf], owner_hwnd: HWND) -> Result<(), ClipboardError> {
        let drop_bytes = encode_dropfiles_bytes(paths)?;
        let mut owned_drop = OwnedHGlobal::from_bytes(&drop_bytes)?;
        let cf_drop_effect = preferred_drop_effect_format();
        let mut owned_effect = if cf_drop_effect != 0 {
            Some(OwnedHGlobal::from_bytes(&DROPEFFECT_COPY.to_le_bytes())?)
        } else {
            None
        };

        let _clip = ClipboardGuard::open(owner_hwnd)?;
        unsafe { EmptyClipboard() }.map_err(|err| ClipboardError::Win32 {
            op: "EmptyClipboard",
            detail: err.to_string(),
        })?;
        unsafe { SetClipboardData(CF_HDROP, HANDLE(owned_drop.handle.0)) }.map_err(|err| {
            ClipboardError::Win32 {
                op: "SetClipboardData(CF_HDROP)",
                detail: err.to_string(),
            }
        })?;
        owned_drop.owned = false;

        if let Some(ref mut eff_mem) = owned_effect {
            if unsafe { SetClipboardData(cf_drop_effect, HANDLE(eff_mem.handle.0)) }.is_ok() {
                eff_mem.owned = false;
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
pub use win_impl::{
    current_clipboard_sequence, dib_to_png, is_files_format_available, png_to_dib_32bpp,
    read_local_clipboard, write_clipboard_files, write_clipboard_image_with_owner,
    write_clipboard_text_with_owner,
};

#[cfg(not(windows))]
pub fn current_clipboard_sequence() -> u32 {
    0
}

#[cfg(not(windows))]
pub fn dib_to_png(_dib: &[u8]) -> Result<(u32, u32, Vec<u8>), ClipboardError> {
    Err(ClipboardError::UnsupportedPlatform)
}

#[cfg(not(windows))]
pub fn png_to_dib_32bpp(_png_bytes: &[u8]) -> Result<Vec<u8>, ClipboardError> {
    Err(ClipboardError::UnsupportedPlatform)
}

#[cfg(not(windows))]
pub fn write_clipboard_text(_text: &str) -> Result<(), ClipboardError> {
    Err(ClipboardError::UnsupportedPlatform)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_png_header(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(32);
        bytes.extend_from_slice(PNG_MAGIC);
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0]);
        bytes
    }

    #[test]
    fn clipboard_tracker_prevents_echo_loops_for_text_image_and_files() {
        // 1. Text anti-loop
        let mut tracker = ClipboardTracker::new(10, Some("initial"));
        assert!(!tracker.seq_changed(10));
        assert!(tracker.seq_changed(11));

        assert_eq!(tracker.observe_local(11, Some("initial".to_owned())), None);

        let outbound = tracker
            .observe_local(12, Some("hello velox".to_owned()))
            .expect("new local clipboard text");
        let expected_hash = clipboard_hash("hello velox");
        assert_eq!(
            outbound,
            ClipboardPayload::Text {
                hash: expected_hash,
                content: "hello velox".to_owned(),
            }
        );
        assert_eq!(
            tracker.should_apply_remote(&outbound).expect("valid"),
            None
        );

        let remote = ClipboardPayload::Text {
            hash: clipboard_hash("from host"),
            content: "from host".to_owned(),
        };
        let apply_hash = tracker
            .should_apply_remote(&remote)
            .expect("valid remote")
            .expect("should apply");
        tracker.mark_applied(apply_hash, 13);
        assert!(!tracker.seq_changed(13));
        assert_eq!(
            tracker.observe_local(14, Some("from host".to_owned())),
            None
        );

        // 2. ImagePng anti-loop
        let png = sample_png_header(320, 180);
        let mut img_payload = ClipboardPayload::ImagePng {
            hash: 0,
            width: 320,
            height: 180,
            png_bytes: png,
        };
        let img_hash = img_payload.content_hash();
        if let ClipboardPayload::ImagePng { ref mut hash, .. } = img_payload {
            *hash = img_hash;
        }
        let img_apply = tracker
            .should_apply_remote(&img_payload)
            .expect("valid image")
            .expect("should apply new image");
        assert_eq!(img_apply, img_hash);
        tracker.mark_applied(img_apply, 15);
        // Echo from local read after apply must be suppressed.
        assert_eq!(
            tracker.observe_local_change(16, Some(LocalClipboardChange::Image(img_payload.clone()))),
            None
        );
        // Same remote image arriving again must also be suppressed.
        assert_eq!(
            tracker.should_apply_remote(&img_payload).expect("valid"),
            None
        );

        // 3. Files anti-loop
        let paths = vec![
            PathBuf::from(r"C:\Users\Demo\Downloads\Velox Received\report.pdf"),
            PathBuf::from(r"C:\Users\Demo\Downloads\Velox Received\src"),
        ];
        let files_hash = compute_files_clipboard_hash(&paths);
        let prepared_files = PreparedRemoteClipboard::Files {
            hash: files_hash,
            paths: paths.clone(),
        };
        let files_apply = tracker
            .should_apply_prepared(&prepared_files)
            .expect("new files should apply");
        assert_eq!(files_apply, files_hash);
        tracker.mark_applied(files_apply, 17);
        // Local read with differently cased Windows drive letter AND reversed order must still
        // hash identically and suppress echo.
        let recased_reordered = vec![
            PathBuf::from(r"c:\users\demo\downloads\velox received\src"),
            PathBuf::from(r"c:\users\demo\downloads\velox received\report.pdf"),
        ];
        let recased_hash = compute_files_clipboard_hash(&recased_reordered);
        assert_eq!(recased_hash, files_hash);
        assert_eq!(
            tracker.observe_local_change(
                18,
                Some(LocalClipboardChange::Files {
                    hash: recased_hash,
                    paths: recased_reordered,
                })
            ),
            None
        );

        // New distinct file selection IS emitted.
        let new_paths = vec![PathBuf::from(r"C:\Projects\velox\Cargo.toml")];
        let new_hash = compute_files_clipboard_hash(&new_paths);
        let emitted = tracker
            .observe_local_change(
                19,
                Some(LocalClipboardChange::Files {
                    hash: new_hash,
                    paths: new_paths.clone(),
                }),
            )
            .expect("distinct files must trigger outbound sync");
        assert_eq!(
            emitted,
            LocalClipboardChange::Files {
                hash: new_hash,
                paths: new_paths,
            }
        );
    }

    #[test]
    fn clipboard_tracker_rejects_oversized_or_nul_payloads() {
        let mut tracker = ClipboardTracker::default();
        let bad_remote = ClipboardPayload::Text {
            hash: 1,
            content: "bad\0text".to_owned(),
        };
        assert!(tracker.should_apply_remote(&bad_remote).is_err());
        assert_eq!(
            tracker.observe_local(1, Some("bad\0text".to_owned())),
            None
        );
        assert_eq!(
            tracker.observe_local(2, Some("x".repeat(MAX_CLIPBOARD_BYTES + 1))),
            None
        );
    }

    #[test]
    fn dropfiles_encode_and_parse_roundtrip_handles_unicode_and_errors() {
        let paths = vec![
            PathBuf::from(r"C:\Users\Cosmin\Desktop\Progetto Città\main.rs"),
            PathBuf::from(r"D:\Lavoro\Specifica_v0.9.pdf"),
            PathBuf::from(r"C:\Temp\spazi nel nome\file (1).png"),
        ];
        let encoded = encode_dropfiles_bytes(&paths).expect("encode DROPFILES");
        assert!(encoded.len() > DROPFILES_HEADER_BYTES);
        // Header checks: pFiles == 20, fWide == 1.
        assert_eq!(u32::from_le_bytes(encoded[0..4].try_into().unwrap()), 20);
        assert_eq!(u32::from_le_bytes(encoded[16..20].try_into().unwrap()), 1);
        // Trailing double-NUL in UTF-16LE.
        assert_eq!(&encoded[encoded.len() - 4..], &[0, 0, 0, 0]);

        let parsed = parse_dropfiles_bytes(&encoded);
        assert_eq!(parsed, paths);

        // Rejects empty list, NUL path, and oversized list.
        assert!(encode_dropfiles_bytes(&[]).is_err());
        assert!(encode_dropfiles_bytes(&[PathBuf::from("bad\0path")]).is_err());
        let too_many: Vec<PathBuf> = (0..=MAX_CLIPBOARD_FILES)
            .map(|i| PathBuf::from(format!("C:\\f{i}.txt")))
            .collect();
        assert!(encode_dropfiles_bytes(&too_many).is_err());

        // Malformed buffers return empty cleanly without panicking.
        assert!(parse_dropfiles_bytes(&[]).is_empty());
        assert!(parse_dropfiles_bytes(&[0u8; 19]).is_empty());
    }

    #[test]
    fn png_dimension_and_dib_wrapper_validate_headers() {
        let png = sample_png_header(1920, 1080);
        assert_eq!(parse_png_dimensions(&png), Some((1920, 1080)));
        assert_eq!(parse_png_dimensions(b"not a png"), None);
        assert_eq!(parse_png_dimensions(&sample_png_header(0, 100)), None);

        // Minimal 2x2 32bpp BI_RGB DIB (40B header + 16B pixels).
        let mut dib = Vec::with_capacity(56);
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&2i32.to_le_bytes());
        dib.extend_from_slice(&2i32.to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&32u16.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        dib.extend_from_slice(&16u32.to_le_bytes());
        dib.extend_from_slice(&[0u8; 16]);
        dib.extend_from_slice(&[0xFF, 0x00, 0x00, 0xFF, 0x00, 0xFF, 0x00, 0xFF]);
        dib.extend_from_slice(&[0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);

        let bmp = build_bmp_from_dib(&dib).expect("valid 32bpp DIB");
        assert_eq!(&bmp[0..2], b"BM");
        assert_eq!(u32::from_le_bytes(bmp[2..6].try_into().unwrap()), 70);
        assert_eq!(u32::from_le_bytes(bmp[10..14].try_into().unwrap()), 54);

        // 32bpp BI_BITFIELDS (40B header + 12B masks + 16B pixels) offsets by 14 + 40 + 12 = 66.
        let mut bf_dib = Vec::with_capacity(68);
        bf_dib.extend_from_slice(&40u32.to_le_bytes());
        bf_dib.extend_from_slice(&2i32.to_le_bytes());
        bf_dib.extend_from_slice(&2i32.to_le_bytes());
        bf_dib.extend_from_slice(&1u16.to_le_bytes());
        bf_dib.extend_from_slice(&32u16.to_le_bytes());
        bf_dib.extend_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
        bf_dib.extend_from_slice(&16u32.to_le_bytes());
        bf_dib.extend_from_slice(&[0u8; 16]);
        bf_dib.extend_from_slice(&0x00FF_0000u32.to_le_bytes());
        bf_dib.extend_from_slice(&0x0000_FF00u32.to_le_bytes());
        bf_dib.extend_from_slice(&0x0000_00FFu32.to_le_bytes());
        bf_dib.extend_from_slice(&[0u8; 16]);
        let bf_bmp = build_bmp_from_dib(&bf_dib).expect("valid BI_BITFIELDS DIB");
        assert_eq!(u32::from_le_bytes(bf_bmp[10..14].try_into().unwrap()), 66);

        assert!(build_bmp_from_dib(&[0u8; 20]).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn wic_dib_png_dib_roundtrip_preserves_dimensions_and_pixels() {
        // 2x2 32bpp BGRA bottom-up DIB.
        let mut dib = Vec::with_capacity(56);
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&2i32.to_le_bytes());
        dib.extend_from_slice(&2i32.to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&32u16.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        dib.extend_from_slice(&16u32.to_le_bytes());
        dib.extend_from_slice(&[0u8; 16]);
        // Bottom row: Blue, Green; Top row: Red, White (BGRA).
        dib.extend_from_slice(&[255, 0, 0, 255, 0, 255, 0, 255]);
        dib.extend_from_slice(&[0, 0, 255, 255, 255, 255, 255, 255]);

        let (w, h, png) = dib_to_png(&dib).expect("WIC DIB -> PNG");
        assert_eq!((w, h), (2, 2));
        assert!(png.starts_with(PNG_MAGIC));
        assert_eq!(parse_png_dimensions(&png), Some((2, 2)));

        let decoded_dib = png_to_dib_32bpp(&png).expect("WIC PNG -> 32bpp DIB");
        assert_eq!(decoded_dib.len(), 40 + 16);
        assert_eq!(u32::from_le_bytes(decoded_dib[0..4].try_into().unwrap()), 40);
        assert_eq!(i32::from_le_bytes(decoded_dib[4..8].try_into().unwrap()), 2);
        assert_eq!(i32::from_le_bytes(decoded_dib[8..12].try_into().unwrap()), 2);
        // Verify RGB channels survived roundtrip (alpha on opaque pixels = 255).
        assert_eq!(&decoded_dib[40..43], &[255, 0, 0]);
        assert_eq!(&decoded_dib[44..47], &[0, 255, 0]);
        assert_eq!(&decoded_dib[48..51], &[0, 0, 255]);
        assert_eq!(&decoded_dib[52..55], &[255, 255, 255]);

        // Trailing GlobalAlloc padding after IEND is trimmed deterministically.
        let mut padded_png = png.clone();
        padded_png.extend_from_slice(&[0u8; 16]);
        assert_eq!(trim_png_to_iend(&padded_png), png.as_slice());

        // Async offload helper produces validated ImagePng payload with deterministic content hash.
        let payload = encode_dib_to_clipboard_payload(&dib).expect("encode_dib_to_clipboard_payload");
        assert!(payload.validate().is_ok());
        if let ClipboardPayload::ImagePng { hash, width, height, .. } = &payload {
            assert_eq!((*width, *height), (2, 2));
            assert_eq!(*hash, payload.content_hash());
        } else {
            panic!("expected ImagePng payload");
        }
    }

    #[test]
    fn clipboard_tracker_busy_does_not_advance_seq_and_retries_cleanly() {
        let mut tracker = ClipboardTracker::new(40, Some("old"));
        assert!(!tracker.seq_changed(40));
        assert!(tracker.seq_changed(41));

        // OpenClipboard contention (`Busy`) at seq 41 must NOT advance `last_seq`.
        assert_eq!(
            tracker.observe_local_outcome(41, LocalReadOutcome::Busy),
            None
        );
        assert!(
            tracker.seq_changed(41),
            "last_seq must stay at 40 after Busy so seq 41 is retried"
        );

        // Retry on the exact same seq 41 now succeeds and emits the payload.
        let fresh = ClipboardPayload::Text {
            hash: clipboard_hash("fresh after busy"),
            content: "fresh after busy".to_owned(),
        };
        let emitted = tracker
            .observe_local_outcome(
                41,
                LocalReadOutcome::Changed(LocalClipboardChange::Text(fresh.clone())),
            )
            .expect("retry on same seq after Busy must emit payload");
        assert_eq!(emitted, LocalClipboardChange::Text(fresh));
        assert!(!tracker.seq_changed(41));
    }

    #[test]
    fn client_password_manager_privacy_formats_block_sync() {
        // Normal clipboard content (no privacy markers or history/cloud DWORD == 1) passes.
        assert!(!should_skip_sensitive_clipboard(false, false, None, None));
        assert!(!should_skip_sensitive_clipboard(false, false, Some(1), Some(1)));

        // Bitwarden / 1Password / Windows Hello: ExcludeClipboardContentFromMonitorProcessing.
        assert!(should_skip_sensitive_clipboard(true, false, None, None));
        assert!(should_skip_sensitive_clipboard(true, false, Some(1), Some(1)));

        // KeePass / KeePassXC: Clipboard Viewer Ignore.
        assert!(should_skip_sensitive_clipboard(false, true, None, None));
        assert!(should_skip_sensitive_clipboard(false, true, Some(1), Some(1)));

        // Windows 10/11 Clipboard History & Cloud Clipboard exclusion DWORD == 0.
        assert!(should_skip_sensitive_clipboard(false, false, Some(0), None));
        assert!(should_skip_sensitive_clipboard(false, false, None, Some(0)));

        // Fail-closed: if CanIncludeInClipboardHistory or CanUploadToCloudClipboard is present
        // on the clipboard but unreadable (`None`), resolve to `Some(0)` and block sync.
        assert_eq!(resolve_privacy_dword_fail_closed(false, None), None);
        assert_eq!(resolve_privacy_dword_fail_closed(true, Some(1)), Some(1));
        assert_eq!(resolve_privacy_dword_fail_closed(true, Some(0)), Some(0));
        assert_eq!(resolve_privacy_dword_fail_closed(true, None), Some(0));
        assert!(should_skip_sensitive_clipboard(
            false,
            false,
            resolve_privacy_dword_fail_closed(true, None),
            None,
        ));
        assert!(should_skip_sensitive_clipboard(
            false,
            false,
            None,
            resolve_privacy_dword_fail_closed(true, None),
        ));

        // Sensitive skip returns EmptyOrUnsupported: tracker advances seq without emitting or
        // perturbing prior hash state so secrets are never sent to the remote PC.
        let mut tracker = ClipboardTracker::new(50, Some("previous public text"));
        assert_eq!(
            tracker.observe_local_outcome(51, LocalReadOutcome::EmptyOrUnsupported),
            None
        );
        assert!(!tracker.seq_changed(51));

        // On Windows, verify all 4 OS clipboard formats register as distinct non-zero IDs
        // and invoking `is_clipboard_sensitive_locked()` outside OpenClipboard never panics.
        #[cfg(windows)]
        {
            let fmts = win_impl::test_sensitive_clipboard_formats();
            assert_eq!(fmts.len(), 4);
            assert!(
                fmts.iter().all(|&f| f != 0),
                "all 4 privacy formats must register: {fmts:?}"
            );
            assert_ne!(fmts[0], fmts[1]);
            assert_ne!(fmts[0], fmts[2]);
            assert_ne!(fmts[0], fmts[3]);
            assert_ne!(fmts[1], fmts[2]);
            assert_ne!(fmts[1], fmts[3]);
            assert_ne!(fmts[2], fmts[3]);
            let _ = win_impl::is_clipboard_sensitive_locked();
        }
    }
}
