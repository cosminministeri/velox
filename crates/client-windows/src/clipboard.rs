use thiserror::Error;
use velox_core::audio::clipboard_hash;
use velox_core::protocol::{ClipboardPayload, ProtocolError, MAX_CLIPBOARD_BYTES};

#[derive(Debug, Error)]
pub enum ClipboardError {
    #[error("clipboard payload validation failed: {0}")]
    Protocol(#[from] ProtocolError),
    #[error("clipboard text exceeds {MAX_CLIPBOARD_BYTES} bytes or contains NUL")]
    InvalidText,
    #[cfg(windows)]
    #[error("Win32 clipboard operation '{op}' failed: {detail}")]
    Win32 { op: &'static str, detail: String },
    #[cfg(not(windows))]
    #[error("Win32 clipboard is only supported on Windows")]
    UnsupportedPlatform,
}

/// Platform-independent anti-loop tracker preventing clipboard echo storms between host and viewer.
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
    pub fn should_apply_remote(&self, payload: &ClipboardPayload) -> Result<Option<u64>, ClipboardError> {
        payload.validate()?;
        let ClipboardPayload::Text { hash, content } = payload;
        let computed = clipboard_hash(content);
        if computed == self.last_hash || (*hash != 0 && *hash == self.last_hash) {
            return Ok(None);
        }
        Ok(Some(computed))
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
    pub fn observe_local(&mut self, current_seq: u32, text: Option<String>) -> Option<ClipboardPayload> {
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
}

/// Stateful Win32 clipboard synchronizer with RAII Win32 handle safety and FNV-1a anti-loop hashing.
pub struct ClipboardSync {
    tracker: ClipboardTracker,
}

impl Default for ClipboardSync {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipboardSync {
    pub fn new() -> Self {
        let seq = current_clipboard_sequence();
        let initial = read_clipboard_text();
        Self {
            tracker: ClipboardTracker::new(seq, initial.as_deref()),
        }
    }

    /// Applies an inbound remote clipboard payload to the local Windows clipboard unless it
    /// matches the last applied/observed hash (anti-loop).
    pub fn apply_remote(&mut self, payload: &ClipboardPayload) -> Result<bool, ClipboardError> {
        let Some(computed_hash) = self.tracker.should_apply_remote(payload)? else {
            return Ok(false);
        };
        let ClipboardPayload::Text { content, .. } = payload;
        write_clipboard_text(content)?;
        self.tracker
            .mark_applied(computed_hash, current_clipboard_sequence());
        Ok(true)
    }

    /// Polls for a local clipboard text modification using `GetClipboardSequenceNumber` fast-path.
    pub fn poll_local_change(&mut self) -> Option<ClipboardPayload> {
        let seq = current_clipboard_sequence();
        if !self.tracker.seq_changed(seq) {
            return None;
        }
        let text = read_clipboard_text();
        self.tracker.observe_local(seq, text)
    }
}

#[cfg(windows)]
mod win_impl {
    use std::thread;
    use std::time::Duration;

    use velox_core::protocol::MAX_CLIPBOARD_BYTES;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
        IsClipboardFormatAvailable, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
    };

    use super::ClipboardError;

    const CF_UNICODETEXT: u32 = 13;
    const OPEN_RETRIES: usize = 3;

    struct ClipboardGuard;

    impl ClipboardGuard {
        fn open() -> Result<Self, ClipboardError> {
            let mut last_err = None;
            for attempt in 0..OPEN_RETRIES {
                // SAFETY: Opens the system clipboard with no owner HWND.
                match unsafe { OpenClipboard(HWND::default()) } {
                    Ok(()) => return Ok(Self),
                    Err(err) => {
                        last_err = Some(err.to_string());
                        if attempt + 1 < OPEN_RETRIES {
                            thread::sleep(Duration::from_millis(2));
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

    pub fn read_clipboard_text() -> Option<String> {
        // SAFETY: Pure read-only query before attempting to lock the clipboard.
        if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) }.is_err() {
            return None;
        }
        let _guard = ClipboardGuard::open().ok()?;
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
        if text.is_empty() || text.len() > MAX_CLIPBOARD_BYTES {
            None
        } else {
            Some(text)
        }
    }

    pub fn write_clipboard_text(text: &str) -> Result<(), ClipboardError> {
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

        let _clip = ClipboardGuard::open()?;
        unsafe { EmptyClipboard() }.map_err(|err| ClipboardError::Win32 {
            op: "EmptyClipboard",
            detail: err.to_string(),
        })?;

        unsafe { SetClipboardData(CF_UNICODETEXT, HANDLE(owned.handle.0)) }.map_err(|err| {
            ClipboardError::Win32 {
                op: "SetClipboardData",
                detail: err.to_string(),
            }
        })?;

        // Ownership of `hglobal` transferred to the OS clipboard on `SetClipboardData` success.
        owned.owned = false;
        Ok(())
    }
}

#[cfg(windows)]
pub use win_impl::{current_clipboard_sequence, read_clipboard_text, write_clipboard_text};

#[cfg(not(windows))]
pub fn current_clipboard_sequence() -> u32 {
    0
}

#[cfg(not(windows))]
pub fn read_clipboard_text() -> Option<String> {
    None
}

#[cfg(not(windows))]
pub fn write_clipboard_text(_text: &str) -> Result<(), ClipboardError> {
    Err(ClipboardError::UnsupportedPlatform)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_tracker_prevents_echo_loops_and_detects_new_edits() {
        let mut tracker = ClipboardTracker::new(10, Some("initial"));
        assert!(!tracker.seq_changed(10));
        assert!(tracker.seq_changed(11));

        // Same text as initial must not trigger an outbound sync.
        assert_eq!(tracker.observe_local(11, Some("initial".to_owned())), None);

        // Fresh local text triggers outbound payload with matching FNV-1a hash.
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

        // Echoing the same content back from remote is suppressed.
        assert_eq!(
            tracker.should_apply_remote(&outbound).expect("valid"),
            None
        );

        // Distinct remote clipboard text is accepted and marks anti-loop state.
        let remote = ClipboardPayload::Text {
            hash: clipboard_hash("from android"),
            content: "from android".to_owned(),
        };
        let apply_hash = tracker
            .should_apply_remote(&remote)
            .expect("valid remote")
            .expect("should apply");
        tracker.mark_applied(apply_hash, 13);

        // Local poll seeing the remote text we just wrote must NOT bounce it back.
        assert!(!tracker.seq_changed(13));
        assert_eq!(
            tracker.observe_local(14, Some("from android".to_owned())),
            None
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
}
