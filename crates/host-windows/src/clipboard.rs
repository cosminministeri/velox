use velox_core::audio::clipboard_hash;
use velox_core::protocol::{ClipboardPayload, MAX_CLIPBOARD_BYTES};

/// Anti-loop clipboard state tracker shared between local clipboard polling and remote updates.
#[derive(Debug, Default)]
pub struct ClipboardSyncTracker {
    last_hash: Option<u64>,
}

impl ClipboardSyncTracker {
    pub const fn new() -> Self {
        Self { last_hash: None }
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

    /// Reads the OS clipboard and emits a `ClipboardPayload` if new local text was copied.
    pub fn poll_local_change(&mut self) -> Option<ClipboardPayload> {
        let text = read_clipboard_text()?;
        self.observe_local_text(text)
    }

    /// Validates a remote clipboard payload and determines whether it should be written to the OS,
    /// computing the hash strictly from `content` (never trusting peer-supplied `hash`) and
    /// without updating `last_hash` until the OS write actually succeeds.
    pub fn should_apply_remote<'a>(&self, payload: &'a ClipboardPayload) -> Option<&'a str> {
        let ClipboardPayload::Text { content, .. } = payload;
        if content.len() > MAX_CLIPBOARD_BYTES || content.contains('\0') {
            return None;
        }
        let actual_hash = clipboard_hash(content);
        if self.last_hash == Some(actual_hash) {
            return None;
        }
        Some(content.as_str())
    }

    /// Applies a remote `ClipboardPayload` using `write_fn` and records `last_hash` ONLY if the
    /// write returns `true` so transient clipboard lock failures do not swallow retries.
    pub fn apply_remote_with<F>(&mut self, payload: &ClipboardPayload, write_fn: F) -> bool
    where
        F: FnOnce(&str) -> bool,
    {
        let Some(content) = self.should_apply_remote(payload) else {
            return false;
        };
        let actual_hash = clipboard_hash(content);
        if write_fn(content) {
            self.last_hash = Some(actual_hash);
            true
        } else {
            false
        }
    }

    /// Applies a remote `ClipboardPayload` into the local Win32 clipboard with echo suppression.
    pub fn apply_remote(&mut self, payload: &ClipboardPayload) -> bool {
        self.apply_remote_with(payload, write_clipboard_text)
    }
}

/// Decodes a NUL-terminated UTF-16 clipboard slice without silent truncation: returns `None`
/// if the text is empty, contains interior NULs, or exceeds `MAX_CLIPBOARD_BYTES` UTF-8 bytes.
#[cfg(any(windows, test))]
fn decode_clipboard_utf16(wide_slice: &[u16], has_more_units: bool) -> Option<String> {
    let units = match wide_slice.iter().position(|&unit| unit == 0) {
        Some(nul_pos) => &wide_slice[..nul_pos],
        None if has_more_units => return None,
        None => wide_slice,
    };
    if units.len() > MAX_CLIPBOARD_BYTES {
        return None;
    }
    let text = String::from_utf16_lossy(units);
    if text.is_empty() || text.len() > MAX_CLIPBOARD_BYTES || text.contains('\0') {
        None
    } else {
        Some(text)
    }
}

#[cfg(windows)]
mod platform {
    use std::time::Duration;

    use velox_core::protocol::MAX_CLIPBOARD_BYTES;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
        OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
    };
    use windows::Win32::System::Ole::CF_UNICODETEXT;

    const OPEN_RETRIES: usize = 3;

    /// RAII guard ensuring `CloseClipboard` is always called once `OpenClipboard` succeeds.
    struct ClipboardGuard;

    impl ClipboardGuard {
        fn open() -> Option<Self> {
            for attempt in 0..OPEN_RETRIES {
                // SAFETY: `None` associates clipboard ownership with the current task.
                if unsafe { OpenClipboard(None) }.is_ok() {
                    return Some(Self);
                }
                if attempt + 1 < OPEN_RETRIES {
                    std::thread::sleep(Duration::from_millis(5));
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

    /// Reads UTF-16 text from the Windows clipboard (`CF_UNICODETEXT`) safely via RAII guards.
    pub fn read_clipboard_text() -> Option<String> {
        let fmt = u32::from(CF_UNICODETEXT.0);
        // SAFETY: Pure query for clipboard text availability.
        if unsafe { IsClipboardFormatAvailable(fmt) }.is_err() {
            return None;
        }

        let _clip = ClipboardGuard::open()?;
        // SAFETY: Clipboard is open; `GetClipboardData` returns an OS-owned handle valid until close.
        let handle = unsafe { GetClipboardData(fmt) }.ok()?;
        let hglobal = HGLOBAL(handle.0);

        // SAFETY: Queries size of the global memory block so we never read past allocation bounds.
        let byte_len = unsafe { GlobalSize(hglobal) };
        if byte_len < 2 {
            return None;
        }

        let locked = GlobalLockGuard::lock(hglobal)?;
        let total_units = byte_len / 2;
        let max_scan_units = MAX_CLIPBOARD_BYTES.saturating_add(1);
        let scan_units = total_units.min(max_scan_units);
        let has_more_units = total_units > scan_units;

        // SAFETY: `locked.ptr` is locked for reading up to `byte_len` bytes while `locked` is alive.
        let wide_slice = unsafe { std::slice::from_raw_parts(locked.ptr.cast::<u16>(), scan_units) };
        super::decode_clipboard_utf16(wide_slice, has_more_units)
    }

    /// Writes UTF-16 text into the Windows clipboard (`CF_UNICODETEXT`) with leak-safe ownership.
    pub fn write_clipboard_text(text: &str) -> bool {
        if text.len() > MAX_CLIPBOARD_BYTES || text.contains('\0') {
            return false;
        }

        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let byte_len = wide.len() * std::mem::size_of::<u16>();

        let Some(_clip) = ClipboardGuard::open() else {
            return false;
        };

        // SAFETY: Clipboard is open; emptying takes ownership prior to `SetClipboardData`.
        if unsafe { EmptyClipboard() }.is_err() {
            return false;
        }

        // SAFETY: Allocates moveable global memory required by `SetClipboardData`.
        let Ok(hglobal) = (unsafe { GlobalAlloc(GMEM_MOVEABLE, byte_len) }) else {
            return false;
        };

        {
            let Some(locked) = GlobalLockGuard::lock(hglobal) else {
                // SAFETY: `SetClipboardData` was not called; we still own `hglobal`.
                let _ = unsafe { GlobalFree(hglobal) };
                return false;
            };
            // SAFETY: `hglobal` was allocated with exact `byte_len` bytes for `wide`.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    wide.as_ptr(),
                    locked.ptr.cast::<u16>(),
                    wide.len(),
                );
            }
        }

        let fmt = u32::from(CF_UNICODETEXT.0);
        // SAFETY: `hglobal` is unlocked and valid; on `Ok`, Windows assumes ownership of `hglobal`.
        if unsafe { SetClipboardData(fmt, HANDLE(hglobal.0)) }.is_ok() {
            true
        } else {
            // SAFETY: `SetClipboardData` failed, so we remain responsible for freeing `hglobal`.
            let _ = unsafe { GlobalFree(hglobal) };
            false
        }
    }
}

#[cfg(not(windows))]
mod platform {
    pub fn read_clipboard_text() -> Option<String> {
        None
    }

    pub fn write_clipboard_text(_text: &str) -> bool {
        false
    }
}

pub use platform::{read_clipboard_text, write_clipboard_text};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracker_suppresses_local_duplicates_and_remote_echoes() {
        let mut tracker = ClipboardSyncTracker::new();

        // First local observation emits payload.
        let first = tracker
            .observe_local_text("hello velox".to_owned())
            .expect("first change emits");
        assert!(tracker.observe_local_text("hello velox".to_owned()).is_none());

        // Remote echo with same content is suppressed even if peer sends a mismatched hash.
        assert!(tracker.should_apply_remote(&first).is_none());
        let echo_wrong_hash = ClipboardPayload::Text {
            hash: 0xDEAD_BEEF,
            content: "hello velox".to_owned(),
        };
        assert!(tracker.should_apply_remote(&echo_wrong_hash).is_none());

        // Distinct remote content with a spoofed/stale peer hash matching `last_hash` is NOT suppressed.
        let spoofed_hash_remote = ClipboardPayload::Text {
            hash: clipboard_hash("hello velox"),
            content: "from android".to_owned(),
        };
        assert_eq!(
            tracker.should_apply_remote(&spoofed_hash_remote),
            Some("from android")
        );

        // Transient clipboard write failure must NOT update `last_hash`, allowing a clean retry.
        assert!(!tracker.apply_remote_with(&spoofed_hash_remote, |_| false));
        assert_eq!(
            tracker.should_apply_remote(&spoofed_hash_remote),
            Some("from android")
        );

        // Once the write succeeds, `last_hash` is updated and subsequent local echo is suppressed.
        assert!(tracker.apply_remote_with(&spoofed_hash_remote, |text| {
            assert_eq!(text, "from android");
            true
        }));
        assert!(tracker
            .observe_local_text("from android".to_owned())
            .is_none());
        assert!(tracker.should_apply_remote(&spoofed_hash_remote).is_none());
    }

    #[test]
    fn decode_clipboard_utf16_rejects_oversized_without_truncating() {
        // Exact limit with NUL terminator succeeds.
        let mut exact: Vec<u16> = vec![u16::from(b'A'); MAX_CLIPBOARD_BYTES];
        exact.push(0);
        let decoded = decode_clipboard_utf16(&exact, false).expect("exact limit accepted");
        assert_eq!(decoded.len(), MAX_CLIPBOARD_BYTES);

        // Exceeding `MAX_CLIPBOARD_BYTES` by 1 unit (no NUL in scan window, more units follow) is rejected.
        let oversized_window = vec![u16::from(b'A'); MAX_CLIPBOARD_BYTES + 1];
        assert!(decode_clipboard_utf16(&oversized_window, true).is_none());
        assert!(decode_clipboard_utf16(&oversized_window, false).is_none());

        // Short NUL-terminated string inside a much larger GlobalAlloc buffer succeeds.
        let mut padded: Vec<u16> = "short".encode_utf16().collect();
        padded.push(0);
        padded.resize(MAX_CLIPBOARD_BYTES + 1, u16::from(b'X'));
        assert_eq!(
            decode_clipboard_utf16(&padded, true).as_deref(),
            Some("short")
        );
    }
}
