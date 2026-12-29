use std::path::PathBuf;
use std::sync::mpsc as std_mpsc;
use std::thread::JoinHandle;
use std::time::Duration;
#[cfg(windows)]
use std::sync::atomic::AtomicIsize;
#[cfg(windows)]
use std::sync::Arc;

use tokio::sync::{mpsc as tokio_mpsc, oneshot};
use velox_core::audio::clipboard_hash;
#[cfg(any(windows, test))]
use velox_core::clipboard_history::MAX_CLIPBOARD_HISTORY_TEXT_BYTES;
use velox_core::protocol::{
    ClipboardPayload, MAX_CLIPBOARD_BYTES, MAX_CLIPBOARD_FILES, MAX_CLIPBOARD_IMAGE_BYTES,
    MAX_CLIPBOARD_IMAGE_DIMENSION,
};

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
/// Allows full 4096×4096 32bpp BGRA (`64 MiB`) plus `BITMAPINFOHEADER`/`BITMAPV5HEADER` + masks.
pub const MAX_CLIPBOARD_DIB_BYTES: usize = 64 * 1024 * 1024 + 4096;
const MAX_DROPFILES_BYTES: usize = 1024 * 1024;
const DROPFILES_HEADER_LEN: usize = 20;
const BITMAP_FILE_HEADER_LEN: usize = 14;
const BITMAP_INFO_HEADER_LEN: usize = 40;
const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;

/// Outbound local clipboard event emitted immediately by [`HostClipboardDaemon`] when
/// `WM_CLIPBOARDUPDATE` fires on the Windows host.
#[derive(Debug, Clone)]
pub enum LocalClipboardEvent {
    /// Text or PNG image ready to transmit over the clipboard control stream.
    Payload(ClipboardPayload),
    /// One or more local files/directories copied via `CF_HDROP` (`Ctrl+C` in File Explorer).
    FilesCopied { paths: Vec<PathBuf>, hash: u64 },
}

/// Asynchronous commands dispatched to the dedicated Win32 clipboard message-window thread.
#[derive(Debug)]
pub enum ClipboardCommand {
    /// Writes a remote `Text` or `ImagePng` payload into the local Windows clipboard,
    /// optionally signaling `ack` once `SetClipboardData` completes.
    ApplyRemote {
        payload: ClipboardPayload,
        ack: Option<oneshot::Sender<bool>>,
    },
    /// Writes local file/folder paths as `CF_HDROP` (+ `Preferred DropEffect = COPY`) so `Ctrl+V`
    /// in File Explorer pastes the received files directly.
    WriteFiles(Vec<PathBuf>),
    /// Snapshots the current OS clipboard sequence & content hash on client connect so pre-existing
    /// host clipboard contents are not spuriously echoed to the newly connected peer.
    SyncBaseline,
    /// Gracefully destroys the message window, releases COM/WIC, and exits the OS thread.
    Shutdown,
}

/// Decoded clipboard content read from the local OS clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LocalClipboardContent {
    Files(Vec<PathBuf>),
    Text(String),
    ImagePng {
        width: u32,
        height: u32,
        png_bytes: Vec<u8>,
    },
}

/// Result of attempting to read the local OS clipboard for a sequence number.
/// `Busy` distinguishes transient `OpenClipboard` lock contention from an empty/unsupported clipboard
/// so `last_seq` is NEVER advanced on lock contention and retries cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReadClipboardOutcome {
    Read(Option<LocalClipboardContent>),
    Busy,
}

/// Scans a raw PNG buffer (e.g. from Win32 `GlobalSize`-aligned `"PNG"` clipboard memory)
/// chunk-by-chunk up to the terminating `IEND` chunk and trims any trailing allocator padding.
/// Returns `None` if the PNG magic is invalid, truncated, missing `IEND`, or exceeds protocol caps.
pub fn trim_png_to_iend(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 24 || !bytes.starts_with(PNG_MAGIC) {
        return None;
    }
    let mut offset = PNG_MAGIC.len();
    while offset < bytes.len() {
        let header_end = offset.checked_add(8)?;
        if header_end > bytes.len() {
            return None;
        }
        let chunk_len = u32::from_be_bytes(bytes[offset..offset + 4].try_into().ok()?) as usize;
        let chunk_type = &bytes[offset + 4..offset + 8];
        let chunk_end = header_end.checked_add(chunk_len)?.checked_add(4)?;
        if chunk_end > bytes.len() || chunk_end > MAX_CLIPBOARD_IMAGE_BYTES {
            return None;
        }
        if chunk_type == b"IEND" {
            if chunk_len != 0 {
                return None;
            }
            return Some(bytes[..chunk_end].to_vec());
        }
        offset = chunk_end;
    }
    None
}

/// Parses width and height from a PNG byte buffer's `IHDR` chunk while enforcing protocol caps.
pub fn parse_png_dimensions(png_bytes: &[u8]) -> Option<(u32, u32)> {
    if png_bytes.len() < 24 || png_bytes.len() > MAX_CLIPBOARD_IMAGE_BYTES {
        return None;
    }
    if !png_bytes.starts_with(PNG_MAGIC) {
        return None;
    }
    let chunk_len = u32::from_be_bytes(png_bytes[8..12].try_into().ok()?);
    if chunk_len < 13 || &png_bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(png_bytes[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(png_bytes[20..24].try_into().ok()?);
    if width == 0
        || width > MAX_CLIPBOARD_IMAGE_DIMENSION
        || height == 0
        || height > MAX_CLIPBOARD_IMAGE_DIMENSION
    {
        return None;
    }
    Some((width, height))
}

fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Computes a deterministic 64-bit hash over a set of local file paths (order- and case-insensitive
/// on Windows) for anti-loop suppression between `WriteFiles` and `WM_CLIPBOARDUPDATE`.
pub fn hash_clipboard_file_paths(paths: &[PathBuf]) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    let mut normalized: Vec<String> = paths
        .iter()
        .map(|p| p.to_string_lossy().to_ascii_lowercase())
        .collect();
    normalized.sort();

    let mut h = fnv1a_update(FNV_OFFSET, b"VELOX_CLIP_FILE_PATHS_V1\0");
    let count = u32::try_from(normalized.len()).unwrap_or(u32::MAX);
    h = fnv1a_update(h, &count.to_be_bytes());
    for entry in &normalized {
        let len = u32::try_from(entry.len()).unwrap_or(u32::MAX);
        h = fnv1a_update(h, &len.to_be_bytes());
        h = fnv1a_update(h, entry.as_bytes());
    }
    h
}

/// Encodes `paths` into a Win32 `CF_HDROP` (`DROPFILES` + double-NUL UTF-16LE list) buffer.
pub fn encode_dropfiles_bytes(paths: &[PathBuf]) -> Option<Vec<u8>> {
    if paths.is_empty() || paths.len() > MAX_CLIPBOARD_FILES {
        return None;
    }

    let mut wide_units: Vec<u16> = Vec::new();
    for path in paths {
        #[cfg(windows)]
        let units: Vec<u16> = {
            use std::os::windows::ffi::OsStrExt;
            path.as_os_str().encode_wide().collect()
        };
        #[cfg(not(windows))]
        let units: Vec<u16> = path.to_str()?.encode_utf16().collect();

        if units.is_empty() || units.contains(&0) {
            return None;
        }
        wide_units.extend_from_slice(&units);
        wide_units.push(0);
    }
    // Final terminating NUL (double-NUL end of file list).
    wide_units.push(0);

    let total_len = DROPFILES_HEADER_LEN.checked_add(wide_units.len().checked_mul(2)?)?;
    if total_len > MAX_DROPFILES_BYTES {
        return None;
    }

    let mut buf = Vec::with_capacity(total_len);
    // DROPFILES { pFiles: 20, pt: { x: 0, y: 0 }, fNC: FALSE (0), fWide: TRUE (1) }
    buf.extend_from_slice(&(DROPFILES_HEADER_LEN as u32).to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&1u32.to_le_bytes());
    for unit in wide_units {
        buf.extend_from_slice(&unit.to_le_bytes());
    }
    Some(buf)
}

/// Parses a Win32 `CF_HDROP` (`DROPFILES`) byte buffer back into local `PathBuf`s.
#[cfg(test)]
pub fn decode_dropfiles_bytes(bytes: &[u8]) -> Option<Vec<PathBuf>> {
    if bytes.len() < DROPFILES_HEADER_LEN || bytes.len() > MAX_DROPFILES_BYTES {
        return None;
    }
    let p_files = u32::from_le_bytes(bytes[0..4].try_into().ok()?) as usize;
    let f_wide = u32::from_le_bytes(bytes[16..20].try_into().ok()?) != 0;
    if p_files < DROPFILES_HEADER_LEN || p_files >= bytes.len() {
        return None;
    }

    let payload = &bytes[p_files..];
    let mut out = Vec::new();

    if f_wide {
        let mut units = Vec::with_capacity(payload.len() / 2);
        for &[lo, hi] in payload.as_chunks::<2>().0 {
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
                use std::ffi::OsString;
                use std::os::windows::ffi::OsStringExt;
                PathBuf::from(OsString::from_wide(slice))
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
            let s = String::from_utf8_lossy(&payload[start..start + rel_end]).into_owned();
            out.push(PathBuf::from(s));
            start += rel_end + 1;
        }
    }

    (!out.is_empty()).then_some(out)
}

/// Prepends a valid 14-byte `BITMAPFILEHEADER` to raw `CF_DIB` / `CF_DIBV5` bytes so WIC's
/// native BMP decoder can decode all color depths, `BI_BITFIELDS`, and V4/V5 headers cleanly.
pub fn build_bmp_from_dib(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < BITMAP_INFO_HEADER_LEN || dib.len() > MAX_CLIPBOARD_DIB_BYTES {
        return None;
    }
    let bi_size = u32::from_le_bytes(dib[0..4].try_into().ok()?) as usize;
    if bi_size < BITMAP_INFO_HEADER_LEN || bi_size > dib.len() {
        return None;
    }
    let bi_bit_count = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let bi_compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
    let bi_clr_used = u32::from_le_bytes(dib[32..36].try_into().ok()?);

    let extra_palette_bytes: usize = if bi_bit_count <= 8 {
        let colors = if bi_clr_used > 0 {
            bi_clr_used as usize
        } else {
            1usize.checked_shl(u32::from(bi_bit_count))?
        };
        colors.checked_mul(4)?
    } else if bi_size == BITMAP_INFO_HEADER_LEN && bi_compression == BI_BITFIELDS {
        // BITMAPINFOHEADER stores the 3 DWORD RGB masks immediately after the 40-byte header;
        // BITMAPV4HEADER (108) and BITMAPV5HEADER (124) already include them within `bi_size`.
        12usize.checked_add((bi_clr_used as usize).checked_mul(4)?)?
    } else {
        (bi_clr_used as usize).checked_mul(4)?
    };

    let bf_off_bits = BITMAP_FILE_HEADER_LEN
        .checked_add(bi_size)?
        .checked_add(extra_palette_bytes)?;
    let bf_size = BITMAP_FILE_HEADER_LEN.checked_add(dib.len())?;
    if bf_off_bits > bf_size {
        return None;
    }
    let bf_size_u32 = u32::try_from(bf_size).ok()?;
    let bf_off_u32 = u32::try_from(bf_off_bits).ok()?;

    let mut bmp = Vec::with_capacity(bf_size);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&bf_size_u32.to_le_bytes());
    bmp.extend_from_slice(&0u16.to_le_bytes());
    bmp.extend_from_slice(&0u16.to_le_bytes());
    bmp.extend_from_slice(&bf_off_u32.to_le_bytes());
    bmp.extend_from_slice(dib);
    Some(bmp)
}

/// Converts top-down 32bpp BGRA pixels into a bottom-up `BITMAPINFOHEADER` `CF_DIB` buffer
/// compatible with all legacy and modern Windows apps (Paint, Word, Chrome, Discord, Photoshop).
pub fn build_bottom_up_bgra_dib(
    width: u32,
    height: u32,
    top_down_bgra: &[u8],
) -> Option<Vec<u8>> {
    if width == 0
        || width > MAX_CLIPBOARD_IMAGE_DIMENSION
        || height == 0
        || height > MAX_CLIPBOARD_IMAGE_DIMENSION
    {
        return None;
    }
    let row_bytes = (width as usize).checked_mul(4)?;
    let pixel_bytes = row_bytes.checked_mul(height as usize)?;
    if top_down_bgra.len() != pixel_bytes {
        return None;
    }
    let total_len = BITMAP_INFO_HEADER_LEN.checked_add(pixel_bytes)?;
    if total_len > MAX_CLIPBOARD_DIB_BYTES {
        return None;
    }
    let bi_width = i32::try_from(width).ok()?;
    let bi_height = i32::try_from(height).ok()?;
    let bi_size_image = u32::try_from(pixel_bytes).ok()?;

    let mut dib = Vec::with_capacity(total_len);
    // BITMAPINFOHEADER (40 bytes)
    dib.extend_from_slice(&(BITMAP_INFO_HEADER_LEN as u32).to_le_bytes()); // biSize
    dib.extend_from_slice(&bi_width.to_le_bytes()); // biWidth
    dib.extend_from_slice(&bi_height.to_le_bytes()); // biHeight (>0 = bottom-up)
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&BI_RGB.to_le_bytes()); // biCompression
    dib.extend_from_slice(&bi_size_image.to_le_bytes()); // biSizeImage
    dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    for y in (0..height as usize).rev() {
        let row_start = y * row_bytes;
        dib.extend_from_slice(&top_down_bgra[row_start..row_start + row_bytes]);
    }
    Some(dib)
}

/// Anti-loop clipboard state tracker supporting Text, PNG Images, and `CF_HDROP` File selections
/// with dual sequence-number (`GetClipboardSequenceNumber`) and content-hash suppression.
#[derive(Debug, Default)]
pub struct ClipboardSyncTracker {
    last_hash: Option<u64>,
    last_seq: Option<u32>,
}

impl ClipboardSyncTracker {
    pub const fn new() -> Self {
        Self {
            last_hash: None,
            last_seq: None,
        }
    }

    /// Returns `true` if `seq` matches the last already-processed OS clipboard sequence number.
    pub fn is_duplicate_seq(&self, seq: u32) -> bool {
        self.last_seq == Some(seq)
    }

    pub fn record_seq(&mut self, seq: u32) {
        self.last_seq = Some(seq);
    }

    /// Snapshots baseline sequence & hash (e.g. on new client connect) to avoid false echoes.
    pub fn sync_baseline(&mut self, seq: Option<u32>, hash: Option<u64>) {
        self.last_seq = seq;
        if hash.is_some() {
            self.last_hash = hash;
        }
    }

    /// Evaluates newly observed local clipboard text and emits a payload only if it differs
    /// from the last locally sent or remotely applied hash.
    pub fn observe_local_text(&mut self, text: String) -> Option<ClipboardPayload> {
        if text.is_empty() || text.len() > MAX_CLIPBOARD_BYTES || text.contains('\0') {
            return None;
        }
        let hash = clipboard_hash(&text);
        if self.last_hash == Some(hash) {
            return None;
        }
        self.last_hash = Some(hash);
        Some(ClipboardPayload::Text {
            hash,
            content: text,
        })
    }

    /// Evaluates newly observed local clipboard PNG image bytes and emits a payload only if
    /// valid and different from `last_hash`.
    pub fn observe_local_image_png(
        &mut self,
        width: u32,
        height: u32,
        png_bytes: Vec<u8>,
    ) -> Option<ClipboardPayload> {
        let (parsed_w, parsed_h) = parse_png_dimensions(&png_bytes)?;
        let w = if width == 0 { parsed_w } else { width };
        let h = if height == 0 { parsed_h } else { height };
        let mut payload = ClipboardPayload::ImagePng {
            hash: 0,
            width: w,
            height: h,
            png_bytes,
        };
        if payload.validate().is_err() {
            return None;
        }
        let hash = payload.content_hash();
        if self.last_hash == Some(hash) {
            return None;
        }
        if let ClipboardPayload::ImagePng {
            hash: ref mut h_slot,
            ..
        } = payload
        {
            *h_slot = hash;
        }
        self.last_hash = Some(hash);
        Some(payload)
    }

    /// Evaluates newly observed local `CF_HDROP` file paths and returns their deterministic hash
    /// only if the selection differs from `last_hash`.
    pub fn observe_local_files(&mut self, paths: &[PathBuf]) -> Option<u64> {
        if paths.is_empty() || paths.len() > MAX_CLIPBOARD_FILES {
            return None;
        }
        let hash = hash_clipboard_file_paths(paths);
        if self.last_hash == Some(hash) {
            return None;
        }
        self.last_hash = Some(hash);
        Some(hash)
    }

    /// Validates a remote clipboard payload and checks whether it differs from `last_hash`,
    /// computing the hash strictly from actual payload bytes (never trusting peer-supplied `hash`).
    pub fn should_apply_remote(&self, payload: &ClipboardPayload) -> bool {
        if payload.validate().is_err() {
            return false;
        }
        let actual_hash = payload.content_hash();
        self.last_hash != Some(actual_hash)
    }

    /// Applies a remote `ClipboardPayload` using `write_fn` and records `last_hash` ONLY if
    /// `write_fn` returns `true`, so transient clipboard lock failures never swallow retries.
    pub fn apply_remote_with<F>(&mut self, payload: &ClipboardPayload, write_fn: F) -> bool
    where
        F: FnOnce(&ClipboardPayload) -> bool,
    {
        if !self.should_apply_remote(payload) {
            return false;
        }
        let actual_hash = payload.content_hash();
        if write_fn(payload) {
            self.last_hash = Some(actual_hash);
            true
        } else {
            false
        }
    }

    /// Processes a read attempt for OS sequence `seq`.
    ///
    /// Crucial anti-drop invariant: if `outcome` is [`ReadClipboardOutcome::Busy`], `last_seq` is
    /// **NOT** updated so the next timer tick / retry re-reads the clipboard cleanly without losing `Ctrl+C`.
    pub(crate) fn process_sequence_read(
        &mut self,
        seq: u32,
        outcome: ReadClipboardOutcome,
    ) -> Option<LocalClipboardEvent> {
        if self.is_duplicate_seq(seq) {
            return None;
        }
        let content = match outcome {
            ReadClipboardOutcome::Busy => return None,
            ReadClipboardOutcome::Read(content) => {
                self.record_seq(seq);
                content
            }
        };
        match content? {
            LocalClipboardContent::Text(text) => self
                .observe_local_text(text)
                .map(LocalClipboardEvent::Payload),
            LocalClipboardContent::ImagePng {
                width,
                height,
                png_bytes,
            } => self
                .observe_local_image_png(width, height, png_bytes)
                .map(LocalClipboardEvent::Payload),
            LocalClipboardContent::Files(paths) => self
                .observe_local_files(&paths)
                .map(|hash| LocalClipboardEvent::FilesCopied { paths, hash }),
        }
    }

    /// Records the hash and post-write OS clipboard sequence number after writing remote files
    /// into `CF_HDROP` so the resulting `WM_CLIPBOARDUPDATE` never bounces back to the client.
    pub fn record_written_files(&mut self, paths: &[PathBuf], seq_after: Option<u32>) {
        if !paths.is_empty() {
            self.last_hash = Some(hash_clipboard_file_paths(paths));
        }
        if let Some(seq) = seq_after {
            self.last_seq = Some(seq);
        }
    }
}

/// Cloneable non-blocking handle for sending remote clipboard writes and baseline resets
/// to [`HostClipboardDaemon`]'s dedicated Win32 message-window thread.
#[derive(Clone)]
pub struct HostClipboardHandle {
    cmd_tx: std_mpsc::Sender<ClipboardCommand>,
    #[cfg(windows)]
    notify_hwnd: Arc<AtomicIsize>,
}

impl HostClipboardHandle {
    pub fn apply_remote(&self, payload: ClipboardPayload) {
        self.send_cmd(ClipboardCommand::ApplyRemote { payload, ack: None });
    }

    /// Sends a remote clipboard payload to the dedicated Win32 clipboard thread and awaits
    /// completion of `SetClipboardData` up to `timeout` so a subsequent `Ctrl+V` input event
    /// never races ahead of clipboard population.
    pub async fn apply_remote_sync(&self, payload: ClipboardPayload, timeout: Duration) -> bool {
        let (ack_tx, ack_rx) = oneshot::channel();
        self.send_cmd(ClipboardCommand::ApplyRemote {
            payload,
            ack: Some(ack_tx),
        });
        match tokio::time::timeout(timeout, ack_rx).await {
            Ok(Ok(ok)) => ok,
            _ => false,
        }
    }

    pub fn write_files(&self, paths: Vec<PathBuf>) {
        if !paths.is_empty() {
            self.send_cmd(ClipboardCommand::WriteFiles(paths));
        }
    }

    pub fn sync_baseline(&self) {
        self.send_cmd(ClipboardCommand::SyncBaseline);
    }

    fn send_cmd(&self, cmd: ClipboardCommand) {
        if self.cmd_tx.send(cmd).is_ok() {
            #[cfg(windows)]
            platform::wake_clipboard_window(&self.notify_hwnd, false);
        }
    }
}

/// Owns the dedicated OS Win32 clipboard message-window thread (`WM_CLIPBOARDUPDATE` + WIC + `CF_HDROP`).
pub struct HostClipboardDaemon {
    cmd_tx: std_mpsc::Sender<ClipboardCommand>,
    #[cfg(windows)]
    notify_hwnd: Arc<AtomicIsize>,
    thread: Option<JoinHandle<()>>,
}

impl HostClipboardDaemon {
    /// Spawns the dedicated clipboard listener thread and returns the daemon + outbound event stream.
    pub fn start() -> Result<(Self, tokio_mpsc::Receiver<LocalClipboardEvent>), String> {
        let (event_tx, event_rx) = tokio_mpsc::channel::<LocalClipboardEvent>(16);
        let (cmd_tx, cmd_rx) = std_mpsc::channel::<ClipboardCommand>();

        #[cfg(windows)]
        {
            let notify_hwnd = Arc::new(AtomicIsize::new(0));
            let notify_for_thread = Arc::clone(&notify_hwnd);
            let thread = std::thread::Builder::new()
                .name("velox-clipboard".to_owned())
                .spawn(move || {
                    platform::run_clipboard_daemon_thread(notify_for_thread, cmd_rx, event_tx);
                })
                .map_err(|e| format!("failed to spawn velox-clipboard thread: {e}"))?;

            Ok((
                Self {
                    cmd_tx,
                    notify_hwnd,
                    thread: Some(thread),
                },
                event_rx,
            ))
        }

        #[cfg(not(windows))]
        {
            let _ = (cmd_rx, event_tx);
            Ok((
                Self {
                    cmd_tx,
                    thread: None,
                },
                event_rx,
            ))
        }
    }

    pub fn handle(&self) -> HostClipboardHandle {
        HostClipboardHandle {
            cmd_tx: self.cmd_tx.clone(),
            #[cfg(windows)]
            notify_hwnd: Arc::clone(&self.notify_hwnd),
        }
    }

    /// Gracefully stops the clipboard thread and joins it without leaking Win32/COM handles.
    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        let _ = self.cmd_tx.send(ClipboardCommand::Shutdown);
        #[cfg(windows)]
        platform::wake_clipboard_window(&self.notify_hwnd, true);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for HostClipboardDaemon {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// Decodes a NUL-terminated UTF-16 clipboard slice without silent truncation: returns `None`
/// if the text is empty, contains interior NULs, or exceeds `max_bytes` UTF-8 bytes.
#[cfg(any(windows, test))]
fn decode_clipboard_utf16_capped(
    wide_slice: &[u16],
    has_more_units: bool,
    max_bytes: usize,
) -> Option<String> {
    let units = match wide_slice.iter().position(|&unit| unit == 0) {
        Some(nul_pos) => &wide_slice[..nul_pos],
        None if has_more_units => return None,
        None => wide_slice,
    };
    if units.len() > max_bytes {
        return None;
    }
    let text = String::from_utf16_lossy(units);
    if text.is_empty() || text.len() > max_bytes || text.contains('\0') {
        None
    } else {
        Some(text)
    }
}

/// Decodes a NUL-terminated UTF-16 clipboard slice without silent truncation: returns `None`
/// if the text is empty, contains interior NULs, or exceeds `MAX_CLIPBOARD_BYTES` UTF-8 bytes.
#[cfg(test)]
fn decode_clipboard_utf16(wide_slice: &[u16], has_more_units: bool) -> Option<String> {
    decode_clipboard_utf16_capped(wide_slice, has_more_units, MAX_CLIPBOARD_BYTES)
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

#[cfg(windows)]
mod platform {
    use std::collections::VecDeque;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
    use std::sync::mpsc as std_mpsc;
    use std::sync::{Arc, OnceLock};
    use std::time::Duration;

    use tokio::sync::mpsc as tokio_mpsc;
    use velox_core::audio::clipboard_hash;
    use velox_core::protocol::{
        ClipboardPayload, MAX_CLIPBOARD_BYTES, MAX_CLIPBOARD_FILES, MAX_CLIPBOARD_IMAGE_BYTES,
        MAX_CLIPBOARD_IMAGE_DIMENSION,
    };
    use windows::core::{w, Interface, PCWSTR};
    use windows::Win32::Foundation::{
        GlobalFree, BOOL, HANDLE, HGLOBAL, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
    };
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
        IWICBitmapFrameEncode, IWICBitmapSource, IWICImagingFactory, IWICPalette,
        WICBitmapDitherTypeNone, WICBitmapEncoderNoCache, WICBitmapPaletteTypeCustom,
        WICDecodeMetadataCacheOnDemand,
    };
    use windows::Win32::System::Com::StructuredStorage::{
        CreateStreamOnHGlobal, GetHGlobalFromStream, IPropertyBag2,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, IStream, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, STREAM_SEEK_END,
    };
    use windows::Win32::System::DataExchange::{
        AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
        GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
        RegisterClipboardFormatW, RemoveClipboardFormatListener, SetClipboardData,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
    };
    use windows::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT};
    use windows::Win32::UI::Shell::{DragQueryFileW, DROPFILES, HDROP};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        GetWindowLongPtrW, KillTimer, PostMessageW, RegisterClassW, SetTimer, SetWindowLongPtrW,
        TranslateMessage, UnregisterClassW, GWLP_USERDATA, HMENU, HWND_MESSAGE, MSG,
        WINDOW_EX_STYLE, WM_APP, WM_CLIPBOARDUPDATE, WM_TIMER, WNDCLASSW, WS_OVERLAPPED,
    };

    use super::{
        build_bmp_from_dib, build_bottom_up_bgra_dib, decode_clipboard_utf16_capped,
        encode_dropfiles_bytes, hash_clipboard_file_paths, parse_png_dimensions,
        should_skip_sensitive_clipboard, trim_png_to_iend, ClipboardCommand, ClipboardSyncTracker,
        LocalClipboardContent, LocalClipboardEvent, ReadClipboardOutcome, BITMAP_INFO_HEADER_LEN,
        DROPFILES_HEADER_LEN, MAX_CLIPBOARD_DIB_BYTES, MAX_CLIPBOARD_HISTORY_TEXT_BYTES,
    };

    // Compile-time verification that our portable DROPFILES header length matches Win32's struct.
    const _: () = assert!(std::mem::size_of::<DROPFILES>() == DROPFILES_HEADER_LEN);

    const OPEN_RETRIES: usize = 6;
    const OPEN_RETRY_DELAY_MS: u64 = 8;
    const SAFETY_TIMER_ID: usize = 1;
    const SAFETY_TIMER_MS: u32 = 500;
    const PENDING_CMD_CAP: usize = 8;
    const PNG_GLOBAL_PADDING_SLACK: usize = 4096;
    const WM_APP_CLIPBOARD_CMD: u32 = WM_APP + 0x41;
    const WM_APP_QUIT: u32 = WM_APP + 0x42;
    const DROPEFFECT_COPY: u32 = 1;

    static CLIP_WND_CLASS_SEQ: AtomicU64 = AtomicU64::new(1);

    /// Cached Win32 registered clipboard format IDs used by Windows password managers
    /// (Bitwarden, 1Password, KeePass, KeePassXC, Windows Hello) to mark secrets private.
    /// Layout: `[ExcludeClipboardContentFromMonitorProcessing, Clipboard Viewer Ignore, CanIncludeInClipboardHistory, CanUploadToCloudClipboard]`.
    static SENSITIVE_CLIPBOARD_FORMATS: OnceLock<Vec<u32>> = OnceLock::new();

    fn sensitive_clipboard_formats() -> &'static [u32] {
        SENSITIVE_CLIPBOARD_FORMATS
            .get_or_init(|| {
                // SAFETY: `RegisterClipboardFormatW` is thread-safe and idempotent across the session.
                let cf_exclude_monitor =
                    unsafe { RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")) };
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

    /// Reads a 4-byte little-endian `DWORD` clipboard payload while the clipboard is already open.
    fn read_dword_while_open(fmt: u32) -> Option<u32> {
        if fmt == 0 {
            return None;
        }
        // SAFETY: Caller holds an active `OpenClipboard` lock on this thread.
        let handle = unsafe { GetClipboardData(fmt) }.ok()?;
        let hglobal = HGLOBAL(handle.0);
        let byte_len = unsafe { GlobalSize(hglobal) };
        if byte_len < 4 {
            return None;
        }
        let locked = GlobalLockGuard::lock(hglobal)?;
        // SAFETY: `locked.ptr` is valid for at least 4 bytes while locked.
        let bytes = unsafe { std::slice::from_raw_parts(locked.ptr.cast::<u8>(), 4) };
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    /// Returns `true` when the currently open Windows clipboard contains a password-manager
    /// privacy marker (`ExcludeClipboardContentFromMonitorProcessing`, `Clipboard Viewer Ignore`,
    /// or `CanIncludeInClipboardHistory == 0`), so secrets never leave the local PC.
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
        let can_include_history = if cf_can_include_history != 0
            && unsafe { IsClipboardFormatAvailable(cf_can_include_history) }.is_ok()
        {
            // Fail-closed: if the format is present on the clipboard but its DWORD cannot be
            // read (e.g. delayed rendering failure or malformed handle), treat as 0 (sensitive).
            Some(read_dword_while_open(cf_can_include_history).unwrap_or(0))
        } else {
            None
        };
        let can_upload_cloud = if cf_can_upload_cloud != 0
            && unsafe { IsClipboardFormatAvailable(cf_can_upload_cloud) }.is_ok()
        {
            // Fail-closed: present-but-unreadable cloud privacy marker is treated as 0 (sensitive).
            Some(read_dword_while_open(cf_can_upload_cloud).unwrap_or(0))
        } else {
            None
        };

        should_skip_sensitive_clipboard(
            has_exclude,
            has_viewer_ignore,
            can_include_history,
            can_upload_cloud,
        )
    }

    /// RAII guard for apartment-threaded COM initialization (`CoInitializeEx` / `CoUninitialize`).
    struct ComStaGuard {
        initialized: bool,
    }

    impl ComStaGuard {
        fn init() -> Self {
            // SAFETY: Initializes COM STA on the current OS thread; `CoUninitialize` is paired
            // strictly when `CoInitializeEx` succeeds (`S_OK` or `S_FALSE`).
            let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
            Self { initialized }
        }
    }

    impl Drop for ComStaGuard {
        fn drop(&mut self) {
            if self.initialized {
                // SAFETY: Matches successful `CoInitializeEx` on this thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    /// RAII guard ensuring `CloseClipboard` is always called once `OpenClipboard` succeeds.
    struct ClipboardGuard;

    impl ClipboardGuard {
        fn open(owner_hwnd: HWND) -> Option<Self> {
            for attempt in 0..OPEN_RETRIES {
                // SAFETY: `owner_hwnd` is a valid message-only window owned by the calling thread,
                // guaranteeing `EmptyClipboard()` + `SetClipboardData()` never fail due to NULL owner.
                if unsafe { OpenClipboard(owner_hwnd) }.is_ok() {
                    return Some(Self);
                }
                if attempt + 1 < OPEN_RETRIES {
                    std::thread::sleep(Duration::from_millis(OPEN_RETRY_DELAY_MS));
                }
            }
            None
        }
    }

    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            // SAFETY: Matches successful `OpenClipboard`.
            let _ = unsafe { CloseClipboard() };
        }
    }

    /// RAII guard ensuring `GlobalUnlock` is called for any successful `GlobalLock`.
    struct GlobalLockGuard {
        handle: HGLOBAL,
        ptr: *mut core::ffi::c_void,
    }

    impl GlobalLockGuard {
        fn lock(handle: HGLOBAL) -> Option<Self> {
            // SAFETY: `handle` is a valid global memory handle.
            let ptr = unsafe { GlobalLock(handle) };
            if ptr.is_null() {
                None
            } else {
                Some(Self { handle, ptr })
            }
        }
    }

    impl Drop for GlobalLockGuard {
        fn drop(&mut self) {
            // SAFETY: Matches successful `GlobalLock`.
            let _ = unsafe { GlobalUnlock(self.handle) };
        }
    }

    /// Lightweight RAII message-only `"STATIC"` window used by standalone clipboard callers
    /// (e.g. `tray.rs`) so `OpenClipboard` ALWAYS receives a real non-null owner `HWND`.
    struct TempMessageWindow(HWND);

    impl TempMessageWindow {
        fn create() -> Option<Self> {
            // SAFETY: Creates a zero-size message-only window using the built-in `"STATIC"` class.
            let hmod = unsafe { GetModuleHandleW(None) }.ok()?;
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    w!(""),
                    WS_OVERLAPPED,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    HMENU::default(),
                    HINSTANCE(hmod.0),
                    None,
                )
            }
            .ok()?;
            (!hwnd.0.is_null()).then_some(Self(hwnd))
        }

        fn hwnd(&self) -> HWND {
            self.0
        }
    }

    impl Drop for TempMessageWindow {
        fn drop(&mut self) {
            if !self.0.0.is_null() {
                // SAFETY: Destroys the temporary message-only window created on this thread.
                // Rendered clipboard data (`SetClipboardData` with non-NULL HGLOBAL) persists
                // on the OS clipboard after the temporary owner window is destroyed.
                let _ = unsafe { DestroyWindow(self.0) };
            }
        }
    }

    /// Shared flag bridged between `clipboard_wnd_proc` and the message loop without re-entrancy.
    struct WndBridge {
        clipboard_dirty: AtomicBool,
    }

    /// RAII guard for the persistent `HostClipboardDaemon` message-only listener window.
    struct ListenerWindow {
        hwnd: HWND,
        class_name_wide: Vec<u16>,
        hinstance: HINSTANCE,
        listener_registered: bool,
        notify_slot: Arc<AtomicIsize>,
    }

    impl ListenerWindow {
        fn create(bridge: &WndBridge, notify_slot: Arc<AtomicIsize>) -> Option<Self> {
            let seq = CLIP_WND_CLASS_SEQ.fetch_add(1, Ordering::Relaxed);
            let class_str = format!("VeloxHostClipWnd_{}_{seq}", std::process::id());
            let class_name_wide: Vec<u16> = class_str
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();

            // SAFETY: Retrieves current module instance handle for class registration.
            let hmod = unsafe { GetModuleHandleW(None) }.ok()?;
            let hinstance = HINSTANCE(hmod.0);

            let wc = WNDCLASSW {
                lpfnWndProc: Some(clipboard_wnd_proc),
                hInstance: hinstance,
                lpszClassName: PCWSTR::from_raw(class_name_wide.as_ptr()),
                ..Default::default()
            };

            // SAFETY: Registers a unique window class for this clipboard listener instance.
            if unsafe { RegisterClassW(&wc) } == 0 {
                return None;
            }

            // SAFETY: Creates a message-only window (`HWND_MESSAGE`) eligible for both
            // `AddClipboardFormatListener` and non-NULL `OpenClipboard(hwnd)` ownership.
            let Ok(hwnd) = (unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    PCWSTR::from_raw(class_name_wide.as_ptr()),
                    w!("VeloxClipboard"),
                    WS_OVERLAPPED,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    HMENU::default(),
                    hinstance,
                    None,
                )
            }) else {
                let _ = unsafe {
                    UnregisterClassW(PCWSTR::from_raw(class_name_wide.as_ptr()), hinstance)
                };
                return None;
            };

            // SAFETY: `bridge` lives on the daemon thread stack and outlives `ListenerWindow::drop`.
            unsafe {
                SetWindowLongPtrW(
                    hwnd,
                    GWLP_USERDATA,
                    std::ptr::from_ref(bridge) as isize,
                );
            }

            // SAFETY: Registers instant `WM_CLIPBOARDUPDATE` notifications on this HWND.
            let listener_registered = unsafe { AddClipboardFormatListener(hwnd) }.is_ok();
            if !listener_registered {
                tracing::warn!("AddClipboardFormatListener failed; falling back to 500ms sequence check");
            }

            // SAFETY: Arms 500ms resilience timer for desktop-switch recovery and missed-update safety.
            let _ = unsafe { SetTimer(hwnd, SAFETY_TIMER_ID, SAFETY_TIMER_MS, None) };

            notify_slot.store(hwnd.0 as isize, Ordering::SeqCst);

            Some(Self {
                hwnd,
                class_name_wide,
                hinstance,
                listener_registered,
                notify_slot,
            })
        }

        fn hwnd(&self) -> HWND {
            self.hwnd
        }
    }

    impl Drop for ListenerWindow {
        fn drop(&mut self) {
            self.notify_slot.store(0, Ordering::SeqCst);
            if !self.hwnd.0.is_null() {
                // SAFETY: Cleans up timer, clipboard listener, userdata pointer, and window handle
                // strictly before `WndBridge` drops or `SetThreadDesktop` is invoked.
                unsafe {
                    let _ = KillTimer(self.hwnd, SAFETY_TIMER_ID);
                    if self.listener_registered {
                        let _ = RemoveClipboardFormatListener(self.hwnd);
                    }
                    SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                    let _ = DestroyWindow(self.hwnd);
                }
            }
            // SAFETY: Unregisters the unique window class after its sole window is destroyed.
            unsafe {
                let _ = UnregisterClassW(
                    PCWSTR::from_raw(self.class_name_wide.as_ptr()),
                    self.hinstance,
                );
            }
        }
    }

    unsafe extern "system" fn clipboard_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_CLIPBOARDUPDATE {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const WndBridge;
            if !ptr.is_null() {
                (&*ptr).clipboard_dirty.store(true, Ordering::Release);
            }
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    pub(super) fn wake_clipboard_window(notify_hwnd: &AtomicIsize, quit: bool) {
        let raw = notify_hwnd.load(Ordering::SeqCst);
        if raw != 0 {
            let hwnd = HWND(raw as *mut core::ffi::c_void);
            let msg = if quit {
                WM_APP_QUIT
            } else {
                WM_APP_CLIPBOARD_CMD
            };
            // SAFETY: `PostMessageW` safely ignores stale/destroyed HWNDs if racing with teardown.
            let _ = unsafe { PostMessageW(hwnd, msg, WPARAM(0), LPARAM(0)) };
        }
    }

    fn alloc_and_set_clipboard_bytes(fmt: u32, bytes: &[u8]) -> bool {
        if bytes.is_empty() {
            return false;
        }
        // SAFETY: Allocates moveable zero-initialized global memory required by `SetClipboardData`.
        let Ok(hglobal) = (unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len()) })
        else {
            return false;
        };
        {
            let Some(locked) = GlobalLockGuard::lock(hglobal) else {
                // SAFETY: `SetClipboardData` was not called; we still own `hglobal`.
                let _ = unsafe { GlobalFree(hglobal) };
                return false;
            };
            // SAFETY: `hglobal` was allocated with `bytes.len()` writable bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), locked.ptr.cast::<u8>(), bytes.len());
            }
        }
        // SAFETY: `hglobal` is unlocked and valid; on `Ok`, Windows assumes ownership of `hglobal`.
        if unsafe { SetClipboardData(fmt, HANDLE(hglobal.0)) }.is_ok() {
            true
        } else {
            // SAFETY: `SetClipboardData` failed, so we remain responsible for freeing `hglobal`.
            let _ = unsafe { GlobalFree(hglobal) };
            false
        }
    }

    fn create_wic_factory() -> Option<IWICImagingFactory> {
        // SAFETY: Creates a thread-local STA WIC imaging factory via COM.
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }.ok()
    }

    /// Encodes raw `CF_DIB` / `CF_DIBV5` bytes into lossless compressed PNG bytes using native WIC.
    fn dib_to_png_with_wic(
        factory: &IWICImagingFactory,
        dib: &[u8],
    ) -> Option<(u32, u32, Vec<u8>)> {
        let bmp = build_bmp_from_dib(dib)?;
        // SAFETY: `bmp` remains alive for the full lifetime of `in_stream`, `decoder`, `frame`,
        // and `converter` within this function scope.
        let in_stream = unsafe { factory.CreateStream() }.ok()?;
        unsafe { in_stream.InitializeFromMemory(&bmp) }.ok()?;
        let in_istream: IStream = in_stream.cast().ok()?;
        let decoder = unsafe {
            factory.CreateDecoderFromStream(
                &in_istream,
                std::ptr::null(),
                WICDecodeMetadataCacheOnDemand,
            )
        }
        .ok()?;
        let frame = unsafe { decoder.GetFrame(0) }.ok()?;

        let mut width = 0u32;
        let mut height = 0u32;
        unsafe { frame.GetSize(&mut width, &mut height) }.ok()?;
        if width == 0
            || width > MAX_CLIPBOARD_IMAGE_DIMENSION
            || height == 0
            || height > MAX_CLIPBOARD_IMAGE_DIMENSION
        {
            return None;
        }

        let converter = unsafe { factory.CreateFormatConverter() }.ok()?;
        let frame_source: IWICBitmapSource = frame.cast().ok()?;
        unsafe {
            converter.Initialize(
                &frame_source,
                &GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone,
                None::<&IWICPalette>,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
        }
        .ok()?;

        // SAFETY: `fDeleteOnRelease = true` means `out_stream` frees its HGLOBAL automatically on drop.
        let out_stream = unsafe { CreateStreamOnHGlobal(HGLOBAL::default(), BOOL(1)) }.ok()?;
        let encoder =
            unsafe { factory.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null()) }.ok()?;
        unsafe { encoder.Initialize(&out_stream, WICBitmapEncoderNoCache) }.ok()?;

        let mut frame_encode: Option<IWICBitmapFrameEncode> = None;
        unsafe { encoder.CreateNewFrame(&mut frame_encode, std::ptr::null_mut()) }.ok()?;
        let frame_encode = frame_encode?;
        unsafe { frame_encode.Initialize(None::<&IPropertyBag2>) }.ok()?;
        unsafe { frame_encode.SetSize(width, height) }.ok()?;
        let mut pixel_fmt = GUID_WICPixelFormat32bppBGRA;
        unsafe { frame_encode.SetPixelFormat(&mut pixel_fmt) }.ok()?;

        let conv_source: IWICBitmapSource = converter.cast().ok()?;
        unsafe { frame_encode.WriteSource(&conv_source, std::ptr::null()) }.ok()?;
        unsafe { frame_encode.Commit() }.ok()?;
        unsafe { encoder.Commit() }.ok()?;

        let mut end_pos = 0u64;
        unsafe { out_stream.Seek(0, STREAM_SEEK_END, Some(&mut end_pos)) }.ok()?;
        let exact_len = usize::try_from(end_pos).ok()?;
        if !(24..=MAX_CLIPBOARD_IMAGE_BYTES).contains(&exact_len) {
            return None;
        }

        let hglobal = unsafe { GetHGlobalFromStream(&out_stream) }.ok()?;
        let alloc_size = unsafe { GlobalSize(hglobal) };
        let copy_len = exact_len.min(alloc_size);
        let locked = GlobalLockGuard::lock(hglobal)?;
        // SAFETY: `locked.ptr` is valid for `alloc_size >= copy_len` bytes while locked.
        let png_bytes =
            unsafe { std::slice::from_raw_parts(locked.ptr.cast::<u8>(), copy_len) }.to_vec();
        drop(locked);
        drop(out_stream);

        let (pw, ph) = parse_png_dimensions(&png_bytes)?;
        Some((pw, ph, png_bytes))
    }

    /// Decodes PNG bytes into a standard bottom-up 32bpp BGRA `CF_DIB` buffer using native WIC.
    fn png_to_dib_with_wic(factory: &IWICImagingFactory, png_bytes: &[u8]) -> Option<Vec<u8>> {
        let (expected_w, expected_h) = parse_png_dimensions(png_bytes)?;
        let pixel_bytes = (expected_w as usize)
            .checked_mul(expected_h as usize)?
            .checked_mul(4)?;
        if pixel_bytes > MAX_CLIPBOARD_DIB_BYTES - BITMAP_INFO_HEADER_LEN {
            return None;
        }

        // SAFETY: `png_bytes` outlives `in_stream`, `decoder`, `frame`, and `converter`.
        let in_stream = unsafe { factory.CreateStream() }.ok()?;
        unsafe { in_stream.InitializeFromMemory(png_bytes) }.ok()?;
        let in_istream: IStream = in_stream.cast().ok()?;
        let decoder = unsafe {
            factory.CreateDecoderFromStream(
                &in_istream,
                std::ptr::null(),
                WICDecodeMetadataCacheOnDemand,
            )
        }
        .ok()?;
        let frame = unsafe { decoder.GetFrame(0) }.ok()?;

        let mut w = 0u32;
        let mut h = 0u32;
        unsafe { frame.GetSize(&mut w, &mut h) }.ok()?;
        if w == 0
            || w > MAX_CLIPBOARD_IMAGE_DIMENSION
            || h == 0
            || h > MAX_CLIPBOARD_IMAGE_DIMENSION
        {
            return None;
        }
        let stride = w.checked_mul(4)?;
        let buf_len = (stride as usize).checked_mul(h as usize)?;
        if buf_len > MAX_CLIPBOARD_DIB_BYTES - BITMAP_INFO_HEADER_LEN {
            return None;
        }

        let converter = unsafe { factory.CreateFormatConverter() }.ok()?;
        let frame_source: IWICBitmapSource = frame.cast().ok()?;
        unsafe {
            converter.Initialize(
                &frame_source,
                &GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone,
                None::<&IWICPalette>,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
        }
        .ok()?;

        let mut bgra = vec![0u8; buf_len];
        unsafe { converter.CopyPixels(std::ptr::null(), stride, &mut bgra) }.ok()?;
        build_bottom_up_bgra_dib(w, h, &bgra)
    }

    /// Reads UTF-16 text from an already-opened clipboard session enforcing `max_bytes`.
    fn read_text_while_open_capped(max_bytes: usize) -> Option<String> {
        let fmt = u32::from(CF_UNICODETEXT.0);
        // SAFETY: Clipboard is open on this thread.
        let handle = unsafe { GetClipboardData(fmt) }.ok()?;
        let hglobal = HGLOBAL(handle.0);
        let byte_len = unsafe { GlobalSize(hglobal) };
        if byte_len < 2 {
            return None;
        }
        let locked = GlobalLockGuard::lock(hglobal)?;
        let total_units = byte_len / 2;
        let max_scan_units = max_bytes.saturating_add(1);
        let scan_units = total_units.min(max_scan_units);
        let has_more_units = total_units > scan_units;
        // SAFETY: `locked.ptr` is locked for reading `scan_units` UTF-16 units.
        let wide_slice = unsafe { std::slice::from_raw_parts(locked.ptr.cast::<u16>(), scan_units) };
        decode_clipboard_utf16_capped(wide_slice, has_more_units, max_bytes)
    }

    /// Reads UTF-16 text from an already-opened clipboard session.
    fn read_text_while_open() -> Option<String> {
        read_text_while_open_capped(MAX_CLIPBOARD_BYTES)
    }

    /// Reads raw bytes from an already-opened clipboard format, enforcing `max_bytes`.
    fn read_bytes_while_open(fmt: u32, max_bytes: usize) -> Option<Vec<u8>> {
        // SAFETY: Clipboard is open on this thread.
        let handle = unsafe { GetClipboardData(fmt) }.ok()?;
        let hglobal = HGLOBAL(handle.0);
        let byte_len = unsafe { GlobalSize(hglobal) };
        if byte_len == 0 || byte_len > max_bytes {
            return None;
        }
        let locked = GlobalLockGuard::lock(hglobal)?;
        // SAFETY: `locked.ptr` is valid for `byte_len` bytes while locked.
        let bytes = unsafe { std::slice::from_raw_parts(locked.ptr.cast::<u8>(), byte_len) }.to_vec();
        Some(bytes)
    }

    /// Reads `CF_HDROP` file paths via `DragQueryFileW` from an already-opened clipboard session.
    fn read_hdrop_while_open() -> Option<Vec<PathBuf>> {
        let fmt = u32::from(CF_HDROP.0);
        // SAFETY: Clipboard is open on this thread; `GetClipboardData(CF_HDROP)` returns an `HDROP`.
        let handle = unsafe { GetClipboardData(fmt) }.ok()?;
        let hdrop = HDROP(handle.0);
        // SAFETY: `0xFFFF_FFFF` queries total dropped file count.
        let count = unsafe { DragQueryFileW(hdrop, 0xFFFF_FFFF, None) };
        if count == 0 {
            return None;
        }
        let capped = (count as usize).min(MAX_CLIPBOARD_FILES);
        let mut paths = Vec::with_capacity(capped);
        for idx in 0..capped {
            // SAFETY: Query required character count (excluding NUL) for file `idx`.
            let char_len = unsafe { DragQueryFileW(hdrop, idx as u32, None) } as usize;
            if char_len == 0 || char_len > 32_768 {
                continue;
            }
            let mut buf = vec![0u16; char_len + 1];
            // SAFETY: Copies UTF-16 path + NUL terminator into `buf`.
            let copied = unsafe { DragQueryFileW(hdrop, idx as u32, Some(&mut buf)) } as usize;
            if copied > 0 && copied <= char_len {
                let path = PathBuf::from(OsString::from_wide(&buf[..copied]));
                // Do NOT call `path.exists()` here: `HostClipboardDaemon` runs under
                // `NT AUTHORITY\SYSTEM` without active-user impersonation, so `exists()` would
                // wrongly drop OneDrive / user-ACL / mapped paths. Real existence and security
                // validation run under `ActiveUserFsScope` in `push_clipboard_files_to_client`.
                if !path.as_os_str().is_empty() {
                    paths.push(path);
                }
            }
        }
        (!paths.is_empty()).then_some(paths)
    }

    /// Reads the highest-priority supported clipboard item (`CF_HDROP` -> `CF_UNICODETEXT` ->
    /// `"PNG"` / `CF_DIBV5` / `CF_DIB`) within a single `OpenClipboard(owner_hwnd)` lock.
    /// Returns [`ReadClipboardOutcome::Busy`] when `OpenClipboard` fails due to transient contention.
    fn read_rich_clipboard(
        owner_hwnd: HWND,
        cf_png: u32,
        wic_factory: &mut Option<IWICImagingFactory>,
    ) -> ReadClipboardOutcome {
        let has_hdrop = unsafe { IsClipboardFormatAvailable(u32::from(CF_HDROP.0)) }.is_ok();
        let has_text = unsafe { IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT.0)) }.is_ok();
        let has_png = cf_png != 0 && unsafe { IsClipboardFormatAvailable(cf_png) }.is_ok();
        let has_dibv5 = unsafe { IsClipboardFormatAvailable(u32::from(CF_DIBV5.0)) }.is_ok();
        let has_dib = unsafe { IsClipboardFormatAvailable(u32::from(CF_DIB.0)) }.is_ok();

        if !has_hdrop && !has_text && !has_png && !has_dibv5 && !has_dib {
            return ReadClipboardOutcome::Read(None);
        }

        let Some(_clip) = ClipboardGuard::open(owner_hwnd) else {
            return ReadClipboardOutcome::Busy;
        };

        // Privacy gate: never exfiltrate secrets marked by Bitwarden, 1Password, KeePass, or Windows Hello.
        if is_clipboard_sensitive_locked() {
            tracing::debug!("skipping password-manager marked clipboard content");
            return ReadClipboardOutcome::Read(None);
        }

        // 1. File Explorer Ctrl+C (`CF_HDROP`)
        if has_hdrop {
            if let Some(paths) = read_hdrop_while_open() {
                return ReadClipboardOutcome::Read(Some(LocalClipboardContent::Files(paths)));
            }
        }

        // 2. Plain Unicode text (`CF_UNICODETEXT`) — prioritized over secondary DIB previews
        // emitted by Word/Excel when copying text cells.
        if has_text {
            if let Some(text) = read_text_while_open() {
                return ReadClipboardOutcome::Read(Some(LocalClipboardContent::Text(text)));
            }
        }

        // 3. Direct registered `"PNG"` clipboard format (trimmed cleanly to IEND to strip `GlobalSize` padding).
        if has_png {
            if let Some(raw_png) =
                read_bytes_while_open(cf_png, MAX_CLIPBOARD_IMAGE_BYTES + PNG_GLOBAL_PADDING_SLACK)
            {
                if let Some(png_bytes) = trim_png_to_iend(&raw_png) {
                    if let Some((width, height)) = parse_png_dimensions(&png_bytes) {
                        return ReadClipboardOutcome::Read(Some(LocalClipboardContent::ImagePng {
                            width,
                            height,
                            png_bytes,
                        }));
                    }
                }
            }
        }

        // 4. `CF_DIBV5` / `CF_DIB` screenshots & browser/app images -> convert to lossless PNG via WIC.
        let dib_bytes = if has_dibv5 {
            read_bytes_while_open(u32::from(CF_DIBV5.0), MAX_CLIPBOARD_DIB_BYTES)
        } else {
            None
        }
        .or_else(|| {
            if has_dib {
                read_bytes_while_open(u32::from(CF_DIB.0), MAX_CLIPBOARD_DIB_BYTES)
            } else {
                None
            }
        });

        drop(_clip);

        if let Some(dib) = dib_bytes {
            if wic_factory.is_none() {
                *wic_factory = create_wic_factory();
            }
            if let Some(ref factory) = wic_factory {
                if let Some((width, height, png_bytes)) = dib_to_png_with_wic(factory, &dib) {
                    return ReadClipboardOutcome::Read(Some(LocalClipboardContent::ImagePng {
                        width,
                        height,
                        png_bytes,
                    }));
                }
            }
        }

        ReadClipboardOutcome::Read(None)
    }

    fn write_text_with_owner(owner_hwnd: HWND, text: &str) -> bool {
        if text.len() > MAX_CLIPBOARD_BYTES || text.contains('\0') {
            return false;
        }
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let byte_len = wide.len() * std::mem::size_of::<u16>();

        let Some(_clip) = ClipboardGuard::open(owner_hwnd) else {
            return false;
        };
        // SAFETY: Clipboard is open with non-NULL `owner_hwnd`; emptying claims ownership.
        if unsafe { EmptyClipboard() }.is_err() {
            return false;
        }

        let bytes = unsafe { std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), byte_len) };
        alloc_and_set_clipboard_bytes(u32::from(CF_UNICODETEXT.0), bytes)
    }

    fn write_image_png_with_owner(
        owner_hwnd: HWND,
        cf_png: u32,
        wic_factory: &mut Option<IWICImagingFactory>,
        png_bytes: &[u8],
    ) -> bool {
        if parse_png_dimensions(png_bytes).is_none() {
            return false;
        }

        // Convert PNG -> bottom-up 32bpp BGRA DIB BEFORE opening clipboard so we minimize lock time.
        if wic_factory.is_none() {
            *wic_factory = create_wic_factory();
        }
        let dib_bytes = wic_factory
            .as_ref()
            .and_then(|factory| png_to_dib_with_wic(factory, png_bytes));

        let Some(_clip) = ClipboardGuard::open(owner_hwnd) else {
            return false;
        };
        // SAFETY: Clipboard is open with non-NULL `owner_hwnd`.
        if unsafe { EmptyClipboard() }.is_err() {
            return false;
        }

        let mut wrote_any = false;
        if cf_png != 0 && alloc_and_set_clipboard_bytes(cf_png, png_bytes) {
            wrote_any = true;
        }
        if let Some(ref dib) = dib_bytes {
            if alloc_and_set_clipboard_bytes(u32::from(CF_DIB.0), dib) {
                wrote_any = true;
            }
        }
        wrote_any
    }

    fn write_files_with_owner(
        owner_hwnd: HWND,
        cf_preferred_drop_effect: u32,
        paths: &[PathBuf],
    ) -> bool {
        let Some(drop_bytes) = encode_dropfiles_bytes(paths) else {
            return false;
        };
        let Some(_clip) = ClipboardGuard::open(owner_hwnd) else {
            return false;
        };
        // SAFETY: Clipboard is open with non-NULL `owner_hwnd`.
        if unsafe { EmptyClipboard() }.is_err() {
            return false;
        }
        if !alloc_and_set_clipboard_bytes(u32::from(CF_HDROP.0), &drop_bytes) {
            return false;
        }
        if cf_preferred_drop_effect != 0 {
            let copy_effect = DROPEFFECT_COPY.to_le_bytes();
            let _ = alloc_and_set_clipboard_bytes(cf_preferred_drop_effect, &copy_effect);
        }
        true
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum LoopControl {
        Continue,
        Quit,
    }

    fn snapshot_baseline(
        owner_hwnd: HWND,
        cf_png: u32,
        wic_factory: &mut Option<IWICImagingFactory>,
        tracker: &mut ClipboardSyncTracker,
    ) {
        let seq = unsafe { GetClipboardSequenceNumber() };
        let hash = match read_rich_clipboard(owner_hwnd, cf_png, wic_factory) {
            ReadClipboardOutcome::Read(Some(LocalClipboardContent::Text(t))) => {
                Some(clipboard_hash(&t))
            }
            ReadClipboardOutcome::Read(Some(LocalClipboardContent::ImagePng {
                width,
                height,
                png_bytes,
            })) => Some(
                ClipboardPayload::ImagePng {
                    hash: 0,
                    width,
                    height,
                    png_bytes,
                }
                .content_hash(),
            ),
            ReadClipboardOutcome::Read(Some(LocalClipboardContent::Files(paths))) => {
                Some(hash_clipboard_file_paths(&paths))
            }
            ReadClipboardOutcome::Read(None) | ReadClipboardOutcome::Busy => None,
        };
        tracker.sync_baseline(Some(seq), hash);
    }

    fn handle_local_clipboard_update(
        owner_hwnd: HWND,
        cf_png: u32,
        wic_factory: &mut Option<IWICImagingFactory>,
        tracker: &mut ClipboardSyncTracker,
        event_tx: &tokio_mpsc::Sender<LocalClipboardEvent>,
    ) {
        let seq = unsafe { GetClipboardSequenceNumber() };
        if tracker.is_duplicate_seq(seq) {
            return;
        }
        let outcome = read_rich_clipboard(owner_hwnd, cf_png, wic_factory);
        if let Some(ev) = tracker.process_sequence_read(seq, outcome) {
            let _ = event_tx.try_send(ev);
        }
    }

    fn enqueue_pending_cmd(pending: &mut VecDeque<ClipboardCommand>, cmd: ClipboardCommand) {
        if pending.len() >= PENDING_CMD_CAP {
            pending.pop_front();
        }
        pending.push_back(cmd);
    }

    fn execute_command(
        owner_hwnd: HWND,
        cf_png: u32,
        cf_preferred_drop_effect: u32,
        wic_factory: &mut Option<IWICImagingFactory>,
        tracker: &mut ClipboardSyncTracker,
        cmd: ClipboardCommand,
    ) -> LoopControl {
        match cmd {
            ClipboardCommand::Shutdown => LoopControl::Quit,
            ClipboardCommand::SyncBaseline => {
                snapshot_baseline(owner_hwnd, cf_png, wic_factory, tracker);
                LoopControl::Continue
            }
            ClipboardCommand::ApplyRemote { payload, ack } => {
                let outcome = if !tracker.should_apply_remote(&payload) {
                    payload.validate().is_ok()
                } else {
                    let applied = tracker.apply_remote_with(&payload, |p| match p {
                        ClipboardPayload::Text { content, .. } => {
                            write_text_with_owner(owner_hwnd, content)
                        }
                        ClipboardPayload::ImagePng { png_bytes, .. } => {
                            write_image_png_with_owner(owner_hwnd, cf_png, wic_factory, png_bytes)
                        }
                        ClipboardPayload::Files { .. } => {
                            // Metadata-only notification; actual local paths arrive via `WriteFiles`.
                            true
                        }
                    });
                    if applied {
                        let seq_after = unsafe { GetClipboardSequenceNumber() };
                        tracker.record_seq(seq_after);
                    } else {
                        tracing::debug!(
                            "remote clipboard write failed (clipboard busy); will allow retry"
                        );
                    }
                    applied
                };
                if let Some(tx) = ack {
                    let _ = tx.send(outcome);
                }
                LoopControl::Continue
            }
            ClipboardCommand::WriteFiles(paths) => {
                if write_files_with_owner(owner_hwnd, cf_preferred_drop_effect, &paths) {
                    let seq_after = unsafe { GetClipboardSequenceNumber() };
                    tracker.record_written_files(&paths, Some(seq_after));
                    tracing::info!(
                        count = paths.len(),
                        "placed received Ag-Sync files into Windows Host clipboard (CF_HDROP)"
                    );
                } else {
                    tracing::warn!(
                        count = paths.len(),
                        "failed to write received Ag-Sync files into Windows Host clipboard"
                    );
                }
                LoopControl::Continue
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn drain_commands(
        owner_hwnd: HWND,
        cf_png: u32,
        cf_preferred_drop_effect: u32,
        wic_factory: &mut Option<IWICImagingFactory>,
        tracker: &mut ClipboardSyncTracker,
        pending: &mut VecDeque<ClipboardCommand>,
        cmd_rx: &std_mpsc::Receiver<ClipboardCommand>,
    ) -> LoopControl {
        while let Some(buffered) = pending.pop_front() {
            if execute_command(
                owner_hwnd,
                cf_png,
                cf_preferred_drop_effect,
                wic_factory,
                tracker,
                buffered,
            ) == LoopControl::Quit
            {
                return LoopControl::Quit;
            }
        }
        loop {
            match cmd_rx.try_recv() {
                Ok(cmd) => {
                    if execute_command(
                        owner_hwnd,
                        cf_png,
                        cf_preferred_drop_effect,
                        wic_factory,
                        tracker,
                        cmd,
                    ) == LoopControl::Quit
                    {
                        return LoopControl::Quit;
                    }
                }
                Err(std_mpsc::TryRecvError::Empty) => return LoopControl::Continue,
                Err(std_mpsc::TryRecvError::Disconnected) => return LoopControl::Quit,
            }
        }
    }

    /// Waits for `ListenerWindow::create` to succeed while buffering incoming commands (cap 8)
    /// instead of dropping them across SYSTEM startup or UAC/Winlogon desktop switches.
    fn acquire_listener_window_buffering(
        bridge: &WndBridge,
        notify_hwnd: &Arc<AtomicIsize>,
        running_as_system: bool,
        cmd_rx: &std_mpsc::Receiver<ClipboardCommand>,
        pending: &mut VecDeque<ClipboardCommand>,
    ) -> Option<ListenerWindow> {
        loop {
            if let Some(win) = ListenerWindow::create(bridge, Arc::clone(notify_hwnd)) {
                return Some(win);
            }
            match cmd_rx.recv_timeout(Duration::from_millis(500)) {
                Ok(ClipboardCommand::Shutdown)
                | Err(std_mpsc::RecvTimeoutError::Disconnected) => return None,
                Ok(cmd) => {
                    enqueue_pending_cmd(pending, cmd);
                    // Drain any burst already queued so Shutdown is observed immediately.
                    loop {
                        match cmd_rx.try_recv() {
                            Ok(ClipboardCommand::Shutdown)
                            | Err(std_mpsc::TryRecvError::Disconnected) => return None,
                            Ok(more) => enqueue_pending_cmd(pending, more),
                            Err(std_mpsc::TryRecvError::Empty) => break,
                        }
                    }
                }
                Err(std_mpsc::RecvTimeoutError::Timeout) => {}
            }
            if running_as_system {
                let _ = crate::service::sync_thread_to_active_input_desktop();
            }
        }
    }

    pub(super) fn run_clipboard_daemon_thread(
        notify_hwnd: Arc<AtomicIsize>,
        cmd_rx: std_mpsc::Receiver<ClipboardCommand>,
        event_tx: tokio_mpsc::Sender<LocalClipboardEvent>,
    ) {
        let _com = ComStaGuard::init();
        let running_as_system = crate::service::is_running_as_system();
        if running_as_system {
            let sync = crate::service::sync_thread_to_active_input_desktop();
            tracing::debug!(result = ?sync, "initial clipboard thread desktop sync (SYSTEM)");
        }

        // SAFETY: Registers standard Windows clipboard format IDs once per thread.
        let cf_png = unsafe { RegisterClipboardFormatW(w!("PNG")) };
        let cf_preferred_drop_effect =
            unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) };

        let mut wic_factory = create_wic_factory();
        let bridge = WndBridge {
            clipboard_dirty: AtomicBool::new(false),
        };
        let mut tracker = ClipboardSyncTracker::new();
        let mut pending_cmds: VecDeque<ClipboardCommand> = VecDeque::with_capacity(PENDING_CMD_CAP);

        let Some(mut listener) = acquire_listener_window_buffering(
            &bridge,
            &notify_hwnd,
            running_as_system,
            &cmd_rx,
            &mut pending_cmds,
        ) else {
            return;
        };

        // Snapshot initial clipboard state so startup does not echo stale clipboard contents.
        snapshot_baseline(listener.hwnd(), cf_png, &mut wic_factory, &mut tracker);

        // Drain any commands buffered or queued while the window was being created.
        if drain_commands(
            listener.hwnd(),
            cf_png,
            cf_preferred_drop_effect,
            &mut wic_factory,
            &mut tracker,
            &mut pending_cmds,
            &cmd_rx,
        ) == LoopControl::Quit
        {
            return;
        }

        let mut msg = MSG::default();
        // SAFETY: Standard Win32 message pump; checks `.0 > 0` to exit cleanly on both `WM_QUIT` (0) and error (-1).
        while unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 } {
            match msg.message {
                WM_APP_QUIT => break,
                WM_APP_CLIPBOARD_CMD => {
                    if drain_commands(
                        listener.hwnd(),
                        cf_png,
                        cf_preferred_drop_effect,
                        &mut wic_factory,
                        &mut tracker,
                        &mut pending_cmds,
                        &cmd_rx,
                    ) == LoopControl::Quit
                    {
                        break;
                    }
                }
                WM_TIMER if msg.wParam.0 == SAFETY_TIMER_ID => {
                    if running_as_system && !crate::service::is_thread_on_active_input_desktop() {
                        // Destroy the listener window first (`SetThreadDesktop` fails with `ERROR_BUSY`
                        // while any window exists on the thread), then switch desktop and recreate.
                        drop(listener);
                        let sync = crate::service::sync_thread_to_active_input_desktop();
                        tracing::info!(
                            result = ?sync,
                            "clipboard daemon re-attached to active input desktop"
                        );
                        match acquire_listener_window_buffering(
                            &bridge,
                            &notify_hwnd,
                            running_as_system,
                            &cmd_rx,
                            &mut pending_cmds,
                        ) {
                            Some(win) => {
                                listener = win;
                                snapshot_baseline(
                                    listener.hwnd(),
                                    cf_png,
                                    &mut wic_factory,
                                    &mut tracker,
                                );
                            }
                            None => return,
                        }
                    }

                    if drain_commands(
                        listener.hwnd(),
                        cf_png,
                        cf_preferred_drop_effect,
                        &mut wic_factory,
                        &mut tracker,
                        &mut pending_cmds,
                        &cmd_rx,
                    ) == LoopControl::Quit
                    {
                        break;
                    }

                    // Safety net: detect clipboard changes if a `WM_CLIPBOARDUPDATE` was dropped across UAC.
                    let seq = unsafe { GetClipboardSequenceNumber() };
                    if !tracker.is_duplicate_seq(seq) {
                        handle_local_clipboard_update(
                            listener.hwnd(),
                            cf_png,
                            &mut wic_factory,
                            &mut tracker,
                            &event_tx,
                        );
                    }
                }
                _ => {
                    // SAFETY: Standard Win32 dispatch for `WM_CLIPBOARDUPDATE` and system messages.
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        let _ = DispatchMessageW(&msg);
                    }
                }
            }

            if bridge.clipboard_dirty.swap(false, Ordering::AcqRel) {
                handle_local_clipboard_update(
                    listener.hwnd(),
                    cf_png,
                    &mut wic_factory,
                    &mut tracker,
                    &event_tx,
                );
            }
        }

        // Explicitly drop `listener` BEFORE `bridge` goes out of scope so `DestroyWindow`
        // completes while `bridge` is still valid.
        drop(listener);
    }

    /// Reads UTF-16 text from the Windows clipboard (`CF_UNICODETEXT`) safely via RAII guards.
    /// Preserved for direct UI/tray callers (`tray.rs`).
    pub fn read_clipboard_text() -> Option<String> {
        let fmt = u32::from(CF_UNICODETEXT.0);
        // SAFETY: Pure query for clipboard text availability.
        if unsafe { IsClipboardFormatAvailable(fmt) }.is_err() {
            return None;
        }
        let temp_owner = TempMessageWindow::create()?;
        let _clip = ClipboardGuard::open(temp_owner.hwnd())?;
        read_text_while_open()
    }

    /// Atomically verifies password-manager privacy markers and reads UTF-16 text
    /// (`CF_UNICODETEXT`) under a SINGLE `OpenClipboard` lock (zero TOCTOU window).
    pub(crate) fn read_privacy_safe_clipboard_text() -> Option<String> {
        let fmt = u32::from(CF_UNICODETEXT.0);
        // SAFETY: Fast pre-check for clipboard text availability before creating temp window.
        if unsafe { IsClipboardFormatAvailable(fmt) }.is_err() {
            return None;
        }
        let temp_owner = TempMessageWindow::create()?;
        let _clip = ClipboardGuard::open(temp_owner.hwnd())?;
        if is_clipboard_sensitive_locked() {
            tracing::debug!("skipping password-manager marked clipboard content (atomic read)");
            return None;
        }
        // SAFETY: Re-verified under the active clipboard lock.
        if unsafe { IsClipboardFormatAvailable(fmt) }.is_err() {
            return None;
        }
        read_text_while_open()
    }

    /// Checks the 4 password-manager privacy formats (`ExcludeClipboardContentFromMonitorProcessing`,
    /// `Clipboard Viewer Ignore`, `CanIncludeInClipboardHistory == 0`, `CanUploadToCloudClipboard == 0`)
    /// atomically under a brief RAII `OpenClipboard`/`CloseClipboard` guard (fail-closed if locked).
    pub fn is_local_clipboard_sensitive_now() -> bool {
        let Some(temp_owner) = TempMessageWindow::create() else {
            return true;
        };
        let Some(_clip) = ClipboardGuard::open(temp_owner.hwnd()) else {
            return true;
        };
        is_clipboard_sensitive_locked()
    }

    /// Fail-closed read of local UTF-16 clipboard text capped to `MAX_CLIPBOARD_HISTORY_TEXT_BYTES`.
    /// Returns `None` if password-manager sensitive, empty, contains NUL, or exceeds the 64 KiB cap.
    pub fn read_local_clipboard_text_safe() -> Option<String> {
        let fmt = u32::from(CF_UNICODETEXT.0);
        // SAFETY: Fast pre-check before creating temporary owner window.
        if unsafe { IsClipboardFormatAvailable(fmt) }.is_err() {
            return None;
        }
        let temp_owner = TempMessageWindow::create()?;
        let _clip = ClipboardGuard::open(temp_owner.hwnd())?;
        if is_clipboard_sensitive_locked() {
            tracing::debug!("skipping password-manager marked clipboard content (safe read)");
            return None;
        }
        // SAFETY: Re-verified under the active clipboard lock.
        if unsafe { IsClipboardFormatAvailable(fmt) }.is_err() {
            return None;
        }
        read_text_while_open_capped(MAX_CLIPBOARD_HISTORY_TEXT_BYTES)
    }

    /// Writes clean UTF-16 text (`CF_UNICODETEXT`) to the local Windows clipboard using a real
    /// message-only owner window and RAII `CloseClipboard` guard with zero leaked allocations.
    pub fn write_local_clipboard_text_safe(text: &str) -> bool {
        if text.is_empty() || text.contains('\0') || text.len() > MAX_CLIPBOARD_BYTES {
            return false;
        }
        write_clipboard_text(text)
    }

    /// Writes sensitive UTF-16 text (e.g. personal keys, PINs, `velox://` access links) to the
    /// local Windows clipboard **atomically with all 4 Windows password-manager privacy markers**
    /// (`ExcludeClipboardContentFromMonitorProcessing`, `Clipboard Viewer Ignore`,
    /// `CanIncludeInClipboardHistory = 0`, `CanUploadToCloudClipboard = 0`) under a single
    /// `OpenClipboard` lock so it is never captured by Windows Clipboard History, Cloud Clipboard,
    /// `HostClipboardDaemon`, or the Velox `Appunti` history tab.
    ///
    /// Fail-closed: if privacy markers cannot be applied, the clipboard is emptied and `false`
    /// is returned so the secret is never left unprotected.
    pub fn write_sensitive_clipboard_text_safe(text: &str) -> bool {
        if text.is_empty() || text.contains('\0') || text.len() > MAX_CLIPBOARD_BYTES {
            return false;
        }
        let fmts = sensitive_clipboard_formats();
        let cf_exclude_monitor = fmts.first().copied().unwrap_or(0);
        let cf_viewer_ignore = fmts.get(1).copied().unwrap_or(0);
        let cf_can_include_history = fmts.get(2).copied().unwrap_or(0);
        let cf_can_upload_cloud = fmts.get(3).copied().unwrap_or(0);
        if cf_exclude_monitor == 0
            || cf_viewer_ignore == 0
            || cf_can_include_history == 0
            || cf_can_upload_cloud == 0
        {
            return false;
        }

        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let byte_len = wide.len() * std::mem::size_of::<u16>();
        let Some(temp_owner) = TempMessageWindow::create() else {
            return false;
        };
        let Some(_clip) = ClipboardGuard::open(temp_owner.hwnd()) else {
            return false;
        };
        // SAFETY: Clipboard is open with non-NULL `temp_owner.hwnd()`.
        if unsafe { EmptyClipboard() }.is_err() {
            return false;
        }

        // SAFETY: `wide` lives across `alloc_and_set_clipboard_bytes` and has `byte_len` bytes.
        let text_bytes =
            unsafe { std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), byte_len) };
        let zero_dword = 0u32.to_le_bytes();

        let ok = alloc_and_set_clipboard_bytes(u32::from(CF_UNICODETEXT.0), text_bytes)
            && alloc_and_set_clipboard_bytes(cf_exclude_monitor, &zero_dword)
            && alloc_and_set_clipboard_bytes(cf_viewer_ignore, &zero_dword)
            && alloc_and_set_clipboard_bytes(cf_can_include_history, &zero_dword)
            && alloc_and_set_clipboard_bytes(cf_can_upload_cloud, &zero_dword);

        if !ok {
            // Fail-closed: never leave an unmarked secret behind on partial failure.
            let _ = unsafe { EmptyClipboard() };
            return false;
        }
        true
    }

    /// Writes UTF-16 text into the Windows clipboard (`CF_UNICODETEXT`) using a real message-only
    /// owner window (never `OpenClipboard(NULL)`). Preserved for direct UI/tray callers (`tray.rs`).
    pub fn write_clipboard_text(text: &str) -> bool {
        let Some(temp_owner) = TempMessageWindow::create() else {
            return false;
        };
        write_text_with_owner(temp_owner.hwnd(), text)
    }

    #[cfg(test)]
    pub(super) fn test_sensitive_clipboard_formats() -> Vec<u32> {
        sensitive_clipboard_formats().to_vec()
    }

    #[cfg(test)]
    pub(super) fn test_wic_dib_png_dib_roundtrip(dib: &[u8]) -> Option<(u32, u32, Vec<u8>, Vec<u8>)> {
        let _com = ComStaGuard::init();
        let factory = create_wic_factory()?;
        let (w, h, png) = dib_to_png_with_wic(&factory, dib)?;
        let out_dib = png_to_dib_with_wic(&factory, &png)?;
        Some((w, h, png, out_dib))
    }
}

#[cfg(not(windows))]
mod platform {
    pub fn read_clipboard_text() -> Option<String> {
        None
    }

    pub(crate) fn read_privacy_safe_clipboard_text() -> Option<String> {
        None
    }

    pub fn is_local_clipboard_sensitive_now() -> bool {
        false
    }

    pub fn read_local_clipboard_text_safe() -> Option<String> {
        None
    }

    pub fn write_local_clipboard_text_safe(_text: &str) -> bool {
        false
    }

    pub fn write_sensitive_clipboard_text_safe(_text: &str) -> bool {
        false
    }

    pub fn write_clipboard_text(_text: &str) -> bool {
        false
    }
}

pub(crate) use platform::read_privacy_safe_clipboard_text;
pub use platform::{
    is_local_clipboard_sensitive_now, read_clipboard_text, read_local_clipboard_text_safe,
    write_clipboard_text, write_local_clipboard_text_safe, write_sensitive_clipboard_text_safe,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_png_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut buf = Vec::with_capacity(33);
        buf.extend_from_slice(PNG_MAGIC);
        buf.extend_from_slice(&13u32.to_be_bytes());
        buf.extend_from_slice(b"IHDR");
        buf.extend_from_slice(&width.to_be_bytes());
        buf.extend_from_slice(&height.to_be_bytes());
        buf.extend_from_slice(&[8, 6, 0, 0, 0]); // bit depth, RGBA, deflate, filter, interlace
        buf.extend_from_slice(&0u32.to_be_bytes()); // dummy CRC for header-only unit tests
        buf
    }

    #[test]
    fn tracker_suppresses_text_duplicates_and_remote_echoes() {
        let mut tracker = ClipboardSyncTracker::new();

        let first = tracker
            .observe_local_text("hello velox".to_owned())
            .expect("first change emits");
        assert!(tracker.observe_local_text("hello velox".to_owned()).is_none());

        // Remote echo with same content is suppressed even if peer sends a mismatched hash.
        assert!(!tracker.should_apply_remote(&first));
        let echo_wrong_hash = ClipboardPayload::Text {
            hash: 0xDEAD_BEEF,
            content: "hello velox".to_owned(),
        };
        assert!(!tracker.should_apply_remote(&echo_wrong_hash));

        // Distinct remote content with a spoofed peer hash matching `last_hash` is NOT suppressed.
        let spoofed_hash_remote = ClipboardPayload::Text {
            hash: clipboard_hash("hello velox"),
            content: "from android".to_owned(),
        };
        assert!(tracker.should_apply_remote(&spoofed_hash_remote));

        // Transient clipboard write failure must NOT update `last_hash`, allowing a clean retry.
        assert!(!tracker.apply_remote_with(&spoofed_hash_remote, |_| false));
        assert!(tracker.should_apply_remote(&spoofed_hash_remote));

        // Once the write succeeds, `last_hash` is updated and subsequent local echo is suppressed.
        assert!(tracker.apply_remote_with(&spoofed_hash_remote, |payload| {
            matches!(payload, ClipboardPayload::Text { content, .. } if content == "from android")
        }));
        assert!(tracker
            .observe_local_text("from android".to_owned())
            .is_none());
        assert!(!tracker.should_apply_remote(&spoofed_hash_remote));
    }

    #[test]
    fn tracker_anti_loop_for_images_and_files() {
        let mut tracker = ClipboardSyncTracker::new();
        let png = sample_png_bytes(640, 480);

        // Local PNG observation emits payload and suppresses duplicates.
        let img_payload = tracker
            .observe_local_image_png(640, 480, png.clone())
            .expect("local png emits");
        assert!(tracker
            .observe_local_image_png(640, 480, png.clone())
            .is_none());
        assert!(!tracker.should_apply_remote(&img_payload));

        // Remote distinct PNG is accepted and suppresses local re-emission.
        let remote_png = sample_png_bytes(1280, 720);
        let remote_payload = ClipboardPayload::ImagePng {
            hash: 0x1234, // bogus peer hash must be ignored
            width: 1280,
            height: 720,
            png_bytes: remote_png.clone(),
        };
        assert!(tracker.apply_remote_with(&remote_payload, |_| true));
        assert!(tracker
            .observe_local_image_png(1280, 720, remote_png)
            .is_none());

        // Written files update both hash and sequence number, suppressing both seq and re-copy echo.
        let files = vec![
            PathBuf::from(r"C:\Users\Alice\Desktop\Velox Received\report.pdf"),
            PathBuf::from(r"C:\Users\Alice\Desktop\Velox Received\notes.txt"),
        ];
        tracker.record_written_files(&files, Some(42));
        assert!(tracker.is_duplicate_seq(42));
        assert!(!tracker.is_duplicate_seq(43));
        // Even if sequence advances, the same file set (even reordered / different case) is suppressed.
        let reordered_case = vec![
            PathBuf::from(r"c:\users\alice\desktop\velox received\NOTES.TXT"),
            PathBuf::from(r"c:\users\alice\desktop\velox received\report.pdf"),
        ];
        assert!(tracker.observe_local_files(&reordered_case).is_none());

        // Different file selection emits a new hash.
        let other = vec![PathBuf::from(r"C:\Users\Alice\Desktop\new.rs")];
        assert!(tracker.observe_local_files(&other).is_some());
    }

    #[test]
    fn png_header_parsing_validates_magic_ihdr_and_dimensions() {
        let valid = sample_png_bytes(1920, 1080);
        assert_eq!(parse_png_dimensions(&valid), Some((1920, 1080)));

        // Truncated or wrong magic rejected.
        assert_eq!(parse_png_dimensions(&valid[..16]), None);
        let mut bad_magic = valid.clone();
        bad_magic[0] = b'X';
        assert_eq!(parse_png_dimensions(&bad_magic), None);

        // Wrong chunk type rejected.
        let mut bad_chunk = valid.clone();
        bad_chunk[12..16].copy_from_slice(b"tEXt");
        assert_eq!(parse_png_dimensions(&bad_chunk), None);

        // Zero or oversized dimensions rejected.
        assert_eq!(parse_png_dimensions(&sample_png_bytes(0, 100)), None);
        assert_eq!(parse_png_dimensions(&sample_png_bytes(100, 0)), None);
        assert_eq!(
            parse_png_dimensions(&sample_png_bytes(MAX_CLIPBOARD_IMAGE_DIMENSION + 1, 100)),
            None
        );
    }

    #[test]
    fn dropfiles_encode_decode_roundtrip_and_rejects_malformed() {
        let paths = vec![
            PathBuf::from(r"C:\Users\Alice\Desktop\Progetto Velox\src\main.rs"),
            PathBuf::from(r"C:\Users\Alice\Downloads\foto_città.png"),
        ];
        let encoded = encode_dropfiles_bytes(&paths).expect("encode DROPFILES");
        assert_eq!(u32::from_le_bytes(encoded[0..4].try_into().unwrap()), 20);
        assert_eq!(u32::from_le_bytes(encoded[16..20].try_into().unwrap()), 1);
        // Must end with double UTF-16 NUL (4 zero bytes).
        assert!(encoded.ends_with(&[0, 0, 0, 0]));

        let decoded = decode_dropfiles_bytes(&encoded).expect("decode DROPFILES");
        assert_eq!(decoded, paths);

        // Empty list & truncated / invalid offsets are rejected.
        assert!(encode_dropfiles_bytes(&[]).is_none());
        assert!(decode_dropfiles_bytes(&[0u8; 10]).is_none());
        let mut bad_offset = encoded.clone();
        bad_offset[0..4].copy_from_slice(&12u32.to_le_bytes()); // < 20
        assert!(decode_dropfiles_bytes(&bad_offset).is_none());
        bad_offset[0..4].copy_from_slice(&(encoded.len() as u32 + 4).to_le_bytes()); // out of bounds
        assert!(decode_dropfiles_bytes(&bad_offset).is_none());
    }

    #[test]
    fn dib_and_bmp_helpers_flip_rows_and_compute_offsets() {
        // 2x2 top-down BGRA: row 0 = blue pixels, row 1 = red pixels.
        let top_down = vec![
            255, 0, 0, 255, 255, 0, 0, 255, // y=0 (top)
            0, 0, 255, 255, 0, 0, 255, 255, // y=1 (bottom)
        ];
        let dib = build_bottom_up_bgra_dib(2, 2, &top_down).expect("build bottom-up DIB");
        assert_eq!(dib.len(), 40 + 16);
        assert_eq!(i32::from_le_bytes(dib[4..8].try_into().unwrap()), 2);
        assert_eq!(i32::from_le_bytes(dib[8..12].try_into().unwrap()), 2);
        // Bottom-up DIB stores y=1 (red) first, then y=0 (blue).
        assert_eq!(&dib[40..48], &[0, 0, 255, 255, 0, 0, 255, 255]);
        assert_eq!(&dib[48..56], &[255, 0, 0, 255, 255, 0, 0, 255]);

        let bmp = build_bmp_from_dib(&dib).expect("wrap DIB as BMP");
        assert_eq!(&bmp[0..2], b"BM");
        assert_eq!(
            u32::from_le_bytes(bmp[10..14].try_into().unwrap()),
            (BITMAP_FILE_HEADER_LEN + BITMAP_INFO_HEADER_LEN) as u32
        );
        assert_eq!(bmp.len(), BITMAP_FILE_HEADER_LEN + dib.len());
    }

    #[test]
    fn decode_clipboard_utf16_rejects_oversized_without_truncating() {
        let mut exact: Vec<u16> = vec![u16::from(b'A'); MAX_CLIPBOARD_BYTES];
        exact.push(0);
        let decoded = decode_clipboard_utf16(&exact, false).expect("exact limit accepted");
        assert_eq!(decoded.len(), MAX_CLIPBOARD_BYTES);

        let oversized_window = vec![u16::from(b'A'); MAX_CLIPBOARD_BYTES + 1];
        assert!(decode_clipboard_utf16(&oversized_window, true).is_none());
        assert!(decode_clipboard_utf16(&oversized_window, false).is_none());

        let mut padded: Vec<u16> = "short".encode_utf16().collect();
        padded.push(0);
        padded.resize(MAX_CLIPBOARD_BYTES + 1, u16::from(b'X'));
        assert_eq!(
            decode_clipboard_utf16(&padded, true).as_deref(),
            Some("short")
        );
    }

    #[cfg(windows)]
    #[test]
    fn wic_dib_png_dib_roundtrip_and_daemon_lifecycle() {
        // 1. Real Windows WIC DIB -> PNG -> DIB pixel-exact roundtrip.
        let (w, h) = (4u32, 3u32);
        let mut top_down = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                top_down.push((x * 60) as u8); // B
                top_down.push((y * 80) as u8); // G
                top_down.push(((x + y) * 35) as u8); // R
                top_down.push(255u8); // A
            }
        }
        let dib = build_bottom_up_bgra_dib(w, h, &top_down).expect("build initial DIB");
        let (enc_w, enc_h, png_bytes, roundtrip_dib) =
            platform::test_wic_dib_png_dib_roundtrip(&dib).expect("WIC roundtrip succeeds");
        assert_eq!((enc_w, enc_h), (w, h));
        assert_eq!(parse_png_dimensions(&png_bytes), Some((w, h)));
        assert_eq!(roundtrip_dib.len(), dib.len());
        assert_eq!(&roundtrip_dib[40..], &dib[40..]);

        // 2. HostClipboardDaemon starts its message-window thread and joins cleanly without clobbering clipboard.
        let (daemon, _rx) = HostClipboardDaemon::start().expect("start clipboard daemon");
        let handle = daemon.handle();
        handle.sync_baseline();
        daemon.stop();
    }

    #[test]
    fn trim_png_to_iend_strips_global_size_padding_and_rejects_corrupt() {
        let mut valid_png = sample_png_bytes(16, 16);
        // Append valid empty IEND chunk: len=0, type="IEND", CRC32=0xAE426082.
        valid_png.extend_from_slice(&0u32.to_be_bytes());
        valid_png.extend_from_slice(b"IEND");
        valid_png.extend_from_slice(&[0xAE, 0x42, 0x60, 0x82]);
        let exact_len = valid_png.len();

        // Append 512 bytes of Win32 GlobalSize slack/garbage after IEND.
        let mut padded = valid_png.clone();
        padded.extend_from_slice(&[0xDE; 512]);
        let trimmed = trim_png_to_iend(&padded).expect("trimmed to IEND");
        assert_eq!(trimmed.len(), exact_len);
        assert_eq!(trimmed, valid_png);

        // Missing IEND -> rejected.
        let no_iend = sample_png_bytes(16, 16);
        assert!(trim_png_to_iend(&no_iend).is_none());

        // Non-zero IEND length -> rejected.
        let mut bad_iend = sample_png_bytes(16, 16);
        bad_iend.extend_from_slice(&4u32.to_be_bytes());
        bad_iend.extend_from_slice(b"IEND");
        bad_iend.extend_from_slice(&[0u8; 8]);
        assert!(trim_png_to_iend(&bad_iend).is_none());

        // Truncated chunk -> rejected.
        assert!(trim_png_to_iend(&valid_png[..exact_len - 2]).is_none());
    }

    #[test]
    fn busy_read_does_not_advance_last_seq_and_retries_cleanly() {
        let mut tracker = ClipboardSyncTracker::new();

        // Transient OpenClipboard lock contention (`Busy`) must NOT record seq 77.
        assert!(tracker
            .process_sequence_read(77, ReadClipboardOutcome::Busy)
            .is_none());
        assert!(!tracker.is_duplicate_seq(77));

        // Retry on the exact same sequence number succeeds and emits the copied text.
        let emitted = tracker.process_sequence_read(
            77,
            ReadClipboardOutcome::Read(Some(LocalClipboardContent::Text("hello retry".to_owned()))),
        );
        assert!(matches!(
            emitted,
            Some(LocalClipboardEvent::Payload(ClipboardPayload::Text { ref content, .. }))
                if content == "hello retry"
        ));
        assert!(tracker.is_duplicate_seq(77));

        // Subsequent poll at seq 77 is suppressed.
        assert!(tracker
            .process_sequence_read(
                77,
                ReadClipboardOutcome::Read(Some(LocalClipboardContent::Text(
                    "different".to_owned()
                ))),
            )
            .is_none());
    }

    #[test]
    fn dib_4096x4096_fits_within_max_clipboard_dib_bytes() {
        // 4096x4096 32bpp BGRA pixel buffer is exactly 64 MiB; with BITMAPINFOHEADER (40B)
        // or BITMAPV5HEADER (124B), total size must fit inside MAX_CLIPBOARD_DIB_BYTES.
        let pixel_bytes: usize = 4096 * 4096 * 4;
        assert!(BITMAP_INFO_HEADER_LEN + pixel_bytes <= MAX_CLIPBOARD_DIB_BYTES);
        assert!(124 + pixel_bytes <= MAX_CLIPBOARD_DIB_BYTES);

        let top_down = vec![0u8; pixel_bytes];
        let dib = build_bottom_up_bgra_dib(4096, 4096, &top_down)
            .expect("4096x4096 32bpp DIB must be accepted");
        assert_eq!(dib.len(), BITMAP_INFO_HEADER_LEN + pixel_bytes);
        let bmp = build_bmp_from_dib(&dib).expect("4096x4096 BMP wrap must succeed");
        assert_eq!(bmp.len(), BITMAP_FILE_HEADER_LEN + dib.len());
    }

    #[test]
    fn password_manager_privacy_formats_block_clipboard_exfiltration() {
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

        // On Windows, verify all 4 OS clipboard formats register as distinct non-zero IDs
        // (and reading sensitive status on an untouched clipboard does not panic).
        #[cfg(windows)]
        {
            let fmts = platform::test_sensitive_clipboard_formats();
            assert_eq!(fmts.len(), 4);
            assert!(fmts.iter().all(|&f| f != 0), "all 4 privacy formats must register: {fmts:?}");
            assert_ne!(fmts[0], fmts[1]);
            assert_ne!(fmts[0], fmts[2]);
            assert_ne!(fmts[0], fmts[3]);
            assert_ne!(fmts[1], fmts[2]);
            assert_ne!(fmts[1], fmts[3]);
            assert_ne!(fmts[2], fmts[3]);
            // Smoke-check helper invocation when clipboard is not opened (safe no-panic fallback).
            let _ = platform::is_clipboard_sensitive_locked();
        }
    }

    #[test]
    fn safe_clipboard_text_helpers_enforce_bounds_and_reject_invalid_inputs() {
        // Empty, interior-NUL, and oversized writes are rejected without mutating the OS clipboard.
        assert!(!write_local_clipboard_text_safe(""));
        assert!(!write_local_clipboard_text_safe("secret\0tail"));
        let too_big = "a".repeat(MAX_CLIPBOARD_BYTES + 1);
        assert!(!write_local_clipboard_text_safe(&too_big));

        // Sensitive writer enforces the exact same invalid-input rejections fail-closed.
        assert!(!write_sensitive_clipboard_text_safe(""));
        assert!(!write_sensitive_clipboard_text_safe("pin\x001234"));
        assert!(!write_sensitive_clipboard_text_safe(&too_big));

        // Capped UTF-16 decoding enforces MAX_CLIPBOARD_HISTORY_TEXT_BYTES without silent truncation.
        let mut exact: Vec<u16> = vec![u16::from(b'Z'); MAX_CLIPBOARD_HISTORY_TEXT_BYTES];
        exact.push(0);
        let ok = decode_clipboard_utf16_capped(&exact, false, MAX_CLIPBOARD_HISTORY_TEXT_BYTES)
            .expect("exact 64 KiB clip accepted");
        assert_eq!(ok.len(), MAX_CLIPBOARD_HISTORY_TEXT_BYTES);

        let over = vec![u16::from(b'Z'); MAX_CLIPBOARD_HISTORY_TEXT_BYTES + 1];
        assert!(
            decode_clipboard_utf16_capped(&over, true, MAX_CLIPBOARD_HISTORY_TEXT_BYTES).is_none()
        );
        assert!(
            decode_clipboard_utf16_capped(&over, false, MAX_CLIPBOARD_HISTORY_TEXT_BYTES).is_none()
        );
    }
}
