use sha2::{Digest, Sha256};

use crate::protocol::{
    AetherClipboardPayload, AETHER_CONTROL_SCHEMA_VERSION, MAX_AETHER_CLIPBOARD_UTF8_BYTES,
    MAX_AETHER_ID_BYTES,
};

/// Maximum number of entries retained in the in-memory secure clipboard history ring.
pub const MAX_CLIPBOARD_HISTORY: usize = 20;

/// Maximum UTF-8 byte length accepted for a single clipboard history entry (64 KiB).
pub const MAX_CLIPBOARD_HISTORY_TEXT_BYTES: usize = 64 * 1024;

/// Maximum number of Unicode scalar values kept in a sanitized single-line preview.
pub const MAX_CLIPBOARD_PREVIEW_CHARS: usize = 96;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardHistoryEntry {
    pub id: u64,
    pub hash: [u8; 32],
    pub text: String,
    pub preview: String,
    pub from_remote: bool,
    pub source_device: Option<String>,
    pub timestamp_unix: u64,
}

/// Sanitizes an optional source device label for clipboard history & `ClipboardV2` payloads
/// (strips control/Bidi chars, trims whitespace, caps safely to `MAX_AETHER_ID_BYTES` UTF-8 bytes).
pub fn sanitize_clipboard_source_device(raw: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len().min(MAX_AETHER_ID_BYTES));
    let mut prev_space = false;
    for ch in raw.trim().chars() {
        let is_ws = matches!(ch, '\n' | '\r' | '\t')
            || (!ch.is_control() && !is_disallowed_preview_format_char(ch) && ch.is_whitespace());
        if !is_ws && (ch.is_control() || is_disallowed_preview_format_char(ch)) {
            continue;
        }
        let out_ch = if is_ws {
            if prev_space {
                continue;
            }
            prev_space = true;
            ' '
        } else {
            prev_space = false;
            ch
        };
        if cleaned.len() + out_ch.len_utf8() > MAX_AETHER_ID_BYTES {
            break;
        }
        cleaned.push(out_ch);
    }
    cleaned.trim().to_owned()
}

/// Formats a 32-byte SHA-256 digest as lowercase 64-char hex.
pub fn sha256_hex_for_text(text: &str) -> String {
    let digest = sha256_bytes(text);
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Builds a validated `AetherClipboardPayload` for plain UTF-8 text (`<= 64 KiB`, no NUL).
/// Returns `None` if text is empty, whitespace-only, contains NUL, or exceeds the protocol cap.
pub fn build_aether_clipboard_payload(
    text: &str,
    source_device: &str,
    timestamp_ms: u64,
) -> Option<AetherClipboardPayload> {
    if text.is_empty()
        || text.trim().is_empty()
        || text.len() > MAX_AETHER_CLIPBOARD_UTF8_BYTES
        || text.contains('\0')
    {
        return None;
    }
    let sha256_hex = sha256_hex_for_text(text);
    let entry_id = format!("clip-{}", &sha256_hex[..16]);
    let clean_source = sanitize_clipboard_source_device(source_device);
    let payload = AetherClipboardPayload {
        schema_version: AETHER_CONTROL_SCHEMA_VERSION,
        entry_id,
        mime: "text/plain".to_owned(),
        content_utf8: text.to_owned(),
        sha256_hex,
        source_device: clean_source,
        timestamp_ms,
        sensitive_redacted: false,
    };
    payload.validate().ok()?;
    Some(payload)
}

#[derive(Debug, Clone)]
pub struct ClipboardHistory {
    entries: Vec<ClipboardHistoryEntry>,
    next_id: u64,
}

impl Default for ClipboardHistory {
    fn default() -> Self {
        Self::new()
    }
}

fn is_disallowed_preview_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Builds a sanitized single-line preview capped at `MAX_CLIPBOARD_PREVIEW_CHARS` (96 chars):
/// strips control/Bidi/invisible formatting characters, collapses whitespace runs to single
/// spaces, trims edges, and appends an ellipsis (`…`) when truncated (still <= 96 chars).
fn build_sanitized_preview(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(MAX_CLIPBOARD_PREVIEW_CHARS * 4));
    let mut char_count = 0usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in text.chars() {
        if matches!(ch, '\n' | '\r' | '\t')
            || (!ch.is_control() && !is_disallowed_preview_format_char(ch) && ch.is_whitespace())
        {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_disallowed_preview_format_char(ch) {
            continue;
        }
        if pending_space {
            if char_count + 1 >= MAX_CLIPBOARD_PREVIEW_CHARS {
                truncated = true;
                break;
            }
            out.push(' ');
            char_count += 1;
            pending_space = false;
        }
        if char_count >= MAX_CLIPBOARD_PREVIEW_CHARS {
            truncated = true;
            break;
        }
        out.push(ch);
        char_count += 1;
    }

    if truncated && MAX_CLIPBOARD_PREVIEW_CHARS > 0 {
        while char_count >= MAX_CLIPBOARD_PREVIEW_CHARS {
            if out.pop().is_none() {
                break;
            }
            char_count -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }

    out
}

fn sha256_bytes(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}

impl ClipboardHistory {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            next_id: 1,
        }
    }

    /// Inserts `text` into the clipboard history (most recent first) and returns its entry ID.
    ///
    /// Rejects empty/whitespace-only strings and entries exceeding
    /// [`MAX_CLIPBOARD_HISTORY_TEXT_BYTES`]. Deduplicates by SHA-256 hash by promoting the
    /// existing entry to index 0 (preserving its ID while updating `from_remote` and
    /// `timestamp_unix`), and caps retention at [`MAX_CLIPBOARD_HISTORY`] (20).
    pub fn push_text(
        &mut self,
        text: &str,
        from_remote: bool,
        timestamp_unix: u64,
    ) -> Option<u64> {
        self.push_text_with_source(text, from_remote, timestamp_unix, None)
    }

    /// Like [`Self::push_text`], while optionally tagging the sanitized originating device name
    /// (e.g. from `AetherClipboardPayload::source_device`).
    pub fn push_text_with_source(
        &mut self,
        text: &str,
        from_remote: bool,
        timestamp_unix: u64,
        source_device: Option<&str>,
    ) -> Option<u64> {
        if text.is_empty()
            || text.len() > MAX_CLIPBOARD_HISTORY_TEXT_BYTES
            || text.trim().is_empty()
        {
            return None;
        }

        let hash = sha256_bytes(text);
        let clean_source = source_device
            .map(sanitize_clipboard_source_device)
            .filter(|s| !s.is_empty());

        if let Some(existing_idx) = self
            .entries
            .iter()
            .position(|entry| entry.hash == hash && entry.text == text)
        {
            let mut existing = self.entries.remove(existing_idx);
            existing.from_remote = from_remote;
            existing.timestamp_unix = timestamp_unix;
            if clean_source.is_some() {
                existing.source_device = clean_source;
            }
            let id = existing.id;
            self.entries.insert(0, existing);
            return Some(id);
        }

        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1).max(1);

        let entry = ClipboardHistoryEntry {
            id,
            hash,
            text: text.to_owned(),
            preview: build_sanitized_preview(text),
            from_remote,
            source_device: clean_source,
            timestamp_unix,
        };
        self.entries.insert(0, entry);
        if self.entries.len() > MAX_CLIPBOARD_HISTORY {
            self.entries.truncate(MAX_CLIPBOARD_HISTORY);
        }
        Some(id)
    }

    /// Returns all entries ordered from most recent to oldest.
    pub fn entries(&self) -> &[ClipboardHistoryEntry] {
        &self.entries
    }

    /// Looks up a history entry by its unique monotonic identifier.
    pub fn get_by_id(&self, id: u64) -> Option<&ClipboardHistoryEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    /// Clears all stored entries (keeping `next_id` monotonic to avoid stale ID reuse).
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_whitespace_and_oversized_text() {
        let mut hist = ClipboardHistory::new();
        assert_eq!(hist.push_text("", false, 100), None);
        assert_eq!(hist.push_text("   \t\r\n  ", true, 101), None);
        assert_eq!(
            hist.push_text(&"a".repeat(MAX_CLIPBOARD_HISTORY_TEXT_BYTES + 1), false, 102),
            None
        );
        assert!(hist.is_empty());

        // Exact cap (64 KiB) is accepted.
        let exact = "x".repeat(MAX_CLIPBOARD_HISTORY_TEXT_BYTES);
        let id = hist
            .push_text(&exact, false, 103)
            .expect("64 KiB entry accepted");
        assert_eq!(hist.len(), 1);
        let entry = hist.get_by_id(id).expect("entry present");
        assert_eq!(entry.text.len(), MAX_CLIPBOARD_HISTORY_TEXT_BYTES);
        assert!(entry.preview.chars().count() <= MAX_CLIPBOARD_PREVIEW_CHARS);
        assert!(entry.preview.ends_with('…'));
    }

    #[test]
    fn deduplicates_by_hash_and_promotes_existing_entry_to_top() {
        let mut hist = ClipboardHistory::new();
        let id1 = hist.push_text("first item", false, 10).expect("id1");
        let id2 = hist.push_text("second item", true, 20).expect("id2");
        let id3 = hist.push_text("third item", false, 30).expect("id3");
        assert_ne!(id1, id2);
        assert_ne!(id2, id3);
        assert_eq!(hist.entries()[0].id, id3);
        assert_eq!(hist.entries()[1].id, id2);
        assert_eq!(hist.entries()[2].id, id1);

        // Re-pushing "first item" promotes it to index 0 without duplicating.
        let promoted = hist.push_text("first item", true, 40).expect("promoted");
        assert_eq!(promoted, id1);
        assert_eq!(hist.len(), 3);
        assert_eq!(hist.entries()[0].id, id1);
        assert!(hist.entries()[0].from_remote);
        assert_eq!(hist.entries()[0].timestamp_unix, 40);
        assert_eq!(hist.entries()[1].id, id3);
        assert_eq!(hist.entries()[2].id, id2);

        let fetched = hist.get_by_id(id1).expect("get_by_id");
        assert_eq!(fetched.text, "first item");
        assert_eq!(fetched.hash, sha256_bytes("first item"));
    }

    #[test]
    fn enforces_max_cap_of_20_entries_evicting_oldest() {
        let mut hist = ClipboardHistory::new();
        let mut ids = Vec::new();
        for i in 0..25u64 {
            let id = hist
                .push_text(&format!("clipboard entry #{i}"), i % 2 == 0, 1000 + i)
                .expect("push");
            ids.push(id);
        }

        assert_eq!(hist.len(), MAX_CLIPBOARD_HISTORY);
        assert_eq!(hist.entries().len(), 20);
        // Most recent (entry #24) is at index 0; oldest retained is entry #5.
        assert_eq!(hist.entries()[0].id, ids[24]);
        assert_eq!(hist.entries()[0].text, "clipboard entry #24");
        assert_eq!(hist.entries()[19].id, ids[5]);
        assert_eq!(hist.entries()[19].text, "clipboard entry #5");

        // Entries #0..#4 were evicted.
        for evicted in &ids[..5] {
            assert!(hist.get_by_id(*evicted).is_none());
        }

        // Clear wipes entries and never reuses old IDs.
        hist.clear();
        assert!(hist.is_empty());
        assert!(hist.get_by_id(ids[24]).is_none());
        let next_id = hist.push_text("fresh after clear", false, 2000).expect("fresh");
        assert!(next_id > ids[24]);
    }

    #[test]
    fn preview_sanitizes_control_and_bidi_chars_and_truncates_to_96_chars() {
        let mut hist = ClipboardHistory::new();
        let dirty = "  hello\r\n\t\x00\x07\x1B[31m\u{202E}world\u{202C}\u{200B}   from   velox  ";
        let id = hist.push_text(dirty, true, 500).expect("dirty accepted");
        let entry = hist.get_by_id(id).expect("entry");
        // Original text is preserved intact, while preview strips control/Bidi chars & collapses ws.
        assert_eq!(entry.text, dirty);
        assert_eq!(entry.preview, "hello [31mworld from velox");
        assert!(!entry.preview.chars().any(|c| c.is_control()));

        // Exactly 96 chars (including trailing whitespace): no spurious truncation ellipsis.
        let exact_96 = "a".repeat(96);
        let id96 = hist.push_text(&exact_96, false, 501).expect("96 chars");
        assert_eq!(hist.get_by_id(id96).expect("e96").preview, exact_96);

        let exact_96_trailing_ws = format!("{exact_96}   \n\t");
        let id96_ws = hist
            .push_text(&exact_96_trailing_ws, false, 501)
            .expect("96 chars + trailing ws");
        assert_eq!(hist.get_by_id(id96_ws).expect("e96_ws").preview, exact_96);

        // 97+ multibyte UTF-8 chars: truncated safely on char boundary to <= 96 chars with ellipsis.
        let long_unicode = "🚀".repeat(120);
        let id_long = hist.push_text(&long_unicode, false, 502).expect("long unicode");
        let preview = &hist.get_by_id(id_long).expect("elong").preview;
        assert_eq!(preview.chars().count(), 96);
        assert!(preview.ends_with('…'));
    }

    #[test]
    fn source_device_and_aether_clipboard_payload_builder_sanitize_and_validate() {
        let mut hist = ClipboardHistory::new();
        let id = hist
            .push_text_with_source(
                "https://velox.app/demo",
                true,
                1_700_000_000,
                Some("  Pixel\u{202E} 9\tPro  "),
            )
            .expect("push with source");
        let entry = hist.get_by_id(id).expect("entry");
        assert_eq!(entry.source_device.as_deref(), Some("Pixel 9 Pro"));

        let payload = build_aether_clipboard_payload(
            "https://velox.app/demo",
            "Cosmin-Fisso\u{202E}",
            1_700_000_000_000,
        )
        .expect("valid payload");
        assert!(payload.validate().is_ok());
        assert_eq!(payload.schema_version, AETHER_CONTROL_SCHEMA_VERSION);
        assert_eq!(payload.mime, "text/plain");
        assert_eq!(payload.source_device, "Cosmin-Fisso");
        assert_eq!(payload.sha256_hex.len(), 64);
        assert!(!payload.sensitive_redacted);
        assert!(build_aether_clipboard_payload("bad\0nul", "PC", 1).is_none());
        assert!(build_aether_clipboard_payload("   ", "PC", 1).is_none());
    }
}
