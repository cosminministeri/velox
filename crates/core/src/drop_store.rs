//! Zero-dependency persistent atomic JSON store for Velox Drop messages (`drop_history.json`).

use std::fmt::Write as _;
use std::io::Read as _;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::protocol::{
    AetherDropKind, AetherDropMessage, MAX_AETHER_DROP_FILE_NAME_BYTES, MAX_AETHER_DROP_TEXT_BYTES,
    MAX_AETHER_ID_BYTES,
};
use crate::settings::{is_forbidden_display_char, push_json_escaped, write_file_atomic};

/// Default filename for the persistent Drop history JSON store.
pub const DROP_STORE_FILENAME: &str = "drop_history.json";

/// Maximum number of Drop entries retained in [`DropStore`].
pub const MAX_DROP_ENTRIES: usize = 100;

/// Maximum JSON file size read from disk (`2 MiB`, bounded well above 100 × 16 KiB entries).
pub const MAX_DROP_STORE_FILE_BYTES: usize = 2 * 1024 * 1024;

const MAX_JSON_DEPTH: usize = 12;

/// A single persisted Drop item stored in [`DropStore`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropEntry {
    pub message_id: String,
    pub sender_device: String,
    pub target_device: Option<String>,
    pub kind: AetherDropKind,
    pub text: String,
    pub file_name: Option<String>,
    pub file_size: Option<u64>,
    pub sha256_hex: Option<String>,
    pub timestamp_unix: u64,
    pub from_self: bool,
}

impl DropEntry {
    /// Builds a sanitized [`DropEntry`] from a wire [`AetherDropMessage`].
    pub fn from_message(msg: &AetherDropMessage, from_self: bool) -> Self {
        Self {
            message_id: msg.message_id.clone(),
            sender_device: msg.sender_device.clone(),
            target_device: msg.target_device.clone(),
            kind: msg.kind,
            text: msg.text.clone(),
            file_name: msg.file_name.clone(),
            file_size: msg.file_size,
            sha256_hex: msg.sha256_hex.clone(),
            timestamp_unix: msg.timestamp_unix,
            from_self,
        }
    }

    fn sanitized(self) -> Option<Self> {
        let message_id = sanitize_message_id(&self.message_id)?;
        let sender_raw = sanitize_single_line(&self.sender_device, MAX_AETHER_ID_BYTES);
        let sender_device = if sender_raw.is_empty() {
            "Unknown".to_owned()
        } else {
            sender_raw
        };
        let target_device = self
            .target_device
            .as_deref()
            .map(|t| sanitize_single_line(t, MAX_AETHER_ID_BYTES))
            .filter(|t| !t.is_empty());
        let text = sanitize_multiline_text(&self.text, MAX_AETHER_DROP_TEXT_BYTES);
        let file_name = self.file_name.as_deref().and_then(sanitize_drop_file_name);
        let sha256_hex = self
            .sha256_hex
            .as_deref()
            .and_then(sanitize_optional_sha256_hex);

        Some(Self {
            message_id,
            sender_device,
            target_device,
            kind: self.kind,
            text,
            file_name,
            file_size: self.file_size,
            sha256_hex,
            timestamp_unix: self.timestamp_unix,
            from_self: self.from_self,
        })
    }
}

/// Persistent in-memory + atomic-JSON Drop history store (capped at `100` newest entries,
/// deduplicated by `message_id`, sorted newest-first).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DropStore {
    entries: Vec<DropEntry>,
}

impl DropStore {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Inserts a sanitized [`DropEntry`], deduplicating by `message_id` and keeping at most
    /// [`MAX_DROP_ENTRIES`] (100) newest entries. Returns `true` if inserted, `false` if
    /// rejected (empty/invalid `message_id`) or duplicate.
    pub fn add_entry(&mut self, entry: DropEntry) -> bool {
        let Some(clean) = entry.sanitized() else {
            return false;
        };
        if self
            .entries
            .iter()
            .any(|existing| existing.message_id == clean.message_id)
        {
            return false;
        }
        // Keep sorted newest-first (`timestamp_unix` descending; ties put newer arrival first).
        let insert_pos = self
            .entries
            .iter()
            .position(|existing| clean.timestamp_unix >= existing.timestamp_unix)
            .unwrap_or(self.entries.len());
        if insert_pos >= MAX_DROP_ENTRIES {
            return false;
        }
        self.entries.insert(insert_pos, clean);
        if self.entries.len() > MAX_DROP_ENTRIES {
            self.entries.truncate(MAX_DROP_ENTRIES);
        }
        true
    }

    /// Returns stored entries ordered newest-first.
    pub fn entries_newest_first(&self) -> &[DropEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Serializes the store to a pretty-printed JSON string without external crates.
    pub fn to_json_string(&self) -> String {
        serialize_drop_store_json(&self.entries)
    }

    /// Parses a [`DropStore`] from JSON text, sanitizing all entries, deduplicating, and
    /// enforcing the `100`-entry cap.
    pub fn from_json_str(input: &str) -> Result<Self, String> {
        parse_drop_store_json(input)
    }

    /// Loads the Drop store from disk, falling back to an empty store if missing, unsafe
    /// (symlink/reparse redirection), oversized, unreadable, or malformed.
    pub fn load_from_path(path: &Path) -> Self {
        if let Err(err) = crate::file_sync::ensure_no_reparse_in_path_chain(path) {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "refusing to load drop_history.json from symlink or reparse path"
            );
            return Self::new();
        }
        let Ok(file) = std::fs::File::open(path) else {
            return Self::new();
        };
        let Ok(meta) = file.metadata() else {
            return Self::new();
        };
        if !meta.file_type().is_file() {
            tracing::warn!(path = %path.display(), "ignoring non-regular drop_history.json");
            return Self::new();
        }
        if meta.len() > MAX_DROP_STORE_FILE_BYTES as u64 {
            tracing::warn!(path = %path.display(), "ignoring oversized drop_history.json");
            return Self::new();
        }
        let mut raw = Vec::new();
        let mut limited = file.take((MAX_DROP_STORE_FILE_BYTES + 1) as u64);
        if limited.read_to_end(&mut raw).is_err() || raw.len() > MAX_DROP_STORE_FILE_BYTES {
            tracing::warn!(path = %path.display(), "failed to read drop_history.json within cap");
            return Self::new();
        }
        let Ok(text) = std::str::from_utf8(&raw) else {
            tracing::warn!(path = %path.display(), "drop_history.json contains invalid UTF-8");
            return Self::new();
        };
        match parse_drop_store_json(text) {
            Ok(store) => store,
            Err(err) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %err,
                    "ignoring corrupt drop_history.json"
                );
                Self::new()
            }
        }
    }

    /// Atomically persists the Drop store to `path` via temp file + `sync_all` + rename,
    /// rejecting symlinks and disallowed NTFS reparse points/junctions in the path chain.
    pub fn save_to_path_atomic(&self, path: &Path) -> Result<(), String> {
        crate::file_sync::ensure_no_reparse_in_path_chain(path)
            .map_err(|e| format!("unsafe drop store path: {e}"))?;
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create drop store directory: {e}"))?;
            crate::file_sync::ensure_no_reparse_in_path_chain(path)
                .map_err(|e| format!("unsafe drop store path: {e}"))?;
        }
        let json = self.to_json_string();
        write_file_atomic(path, json.as_bytes())
            .map_err(|e| format!("failed to save drop store atomically: {e}"))
    }
}

fn sanitize_message_id(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len().min(MAX_AETHER_ID_BYTES));
    for b in raw.trim().bytes() {
        if (0x21..=0x7E).contains(&b) {
            if out.len() >= MAX_AETHER_ID_BYTES {
                break;
            }
            out.push(b as char);
        }
    }
    (!out.is_empty()).then_some(out)
}

fn sanitize_single_line(raw: &str, max_bytes: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_bytes));
    let mut last_space = false;
    for ch in raw.chars() {
        if matches!(ch, '\n' | '\r' | '\t')
            || (!is_forbidden_display_char(ch) && ch.is_whitespace())
        {
            if !out.is_empty() && !last_space {
                if out.len() + 1 > max_bytes {
                    break;
                }
                out.push(' ');
                last_space = true;
            }
            continue;
        }
        if is_forbidden_display_char(ch) {
            continue;
        }
        if out.len() + ch.len_utf8() > max_bytes {
            break;
        }
        out.push(ch);
        last_space = false;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

fn sanitize_multiline_text(raw: &str, max_bytes: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_bytes));
    for ch in raw.chars() {
        let keep = matches!(ch, '\n' | '\r' | '\t') || !is_forbidden_display_char(ch);
        if !keep {
            continue;
        }
        if out.len() + ch.len_utf8() > max_bytes {
            break;
        }
        out.push(ch);
    }
    out
}

fn sanitize_drop_file_name(raw: &str) -> Option<String> {
    let cleaned = sanitize_single_line(raw, MAX_AETHER_DROP_FILE_NAME_BYTES);
    if cleaned.is_empty()
        || cleaned == "."
        || cleaned.contains("..")
        || cleaned.contains('/')
        || cleaned.contains('\\')
        || cleaned.contains(':')
    {
        return None;
    }
    Some(cleaned)
}

fn sanitize_optional_sha256_hex(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(trimmed.to_ascii_lowercase())
    } else {
        None
    }
}

// --- Zero-dependency safe JSON serializer & RFC 8259 parser ---

fn serialize_drop_store_json(entries: &[DropEntry]) -> String {
    let mut out = String::with_capacity(256 + entries.len() * 256);
    out.push_str("{\n  \"version\": 1,\n  \"entries\": [");
    if !entries.is_empty() {
        out.push('\n');
    }
    for (idx, e) in entries.iter().enumerate() {
        out.push_str("    {\n");
        out.push_str("      \"message_id\": ");
        push_json_escaped(&mut out, &e.message_id);
        out.push_str(",\n      \"sender_device\": ");
        push_json_escaped(&mut out, &e.sender_device);
        out.push_str(",\n      \"target_device\": ");
        match e.target_device.as_deref() {
            Some(t) => push_json_escaped(&mut out, t),
            None => out.push_str("null"),
        }
        out.push_str(",\n      \"kind\": ");
        push_json_escaped(&mut out, e.kind.as_str());
        out.push_str(",\n      \"text\": ");
        push_json_escaped(&mut out, &e.text);
        out.push_str(",\n      \"file_name\": ");
        match e.file_name.as_deref() {
            Some(name) => push_json_escaped(&mut out, name),
            None => out.push_str("null"),
        }
        out.push_str(",\n      \"file_size\": ");
        match e.file_size {
            Some(sz) => {
                let _ = write!(&mut out, "{sz}");
            }
            None => out.push_str("null"),
        }
        out.push_str(",\n      \"sha256_hex\": ");
        match e.sha256_hex.as_deref() {
            Some(hex) => push_json_escaped(&mut out, hex),
            None => out.push_str("null"),
        }
        let _ = writeln!(&mut out, ",\n      \"timestamp_unix\": {},", e.timestamp_unix);
        let _ = writeln!(&mut out, "      \"from_self\": {}", e.from_self);
        out.push_str("    }");
        if idx + 1 < entries.len() {
            out.push(',');
        }
        out.push('\n');
    }
    if entries.is_empty() {
        out.push_str("]\n}\n");
    } else {
        out.push_str("  ]\n}\n");
    }
    out
}

enum JsonVal {
    Null,
    Bool(bool),
    UInt(u64),
    NegInt,
    Str(String),
    Array(Vec<JsonVal>),
    Object(Vec<(String, JsonVal)>),
}

struct DropJsonParser<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> DropJsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            input,
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonVal, String> {
        if depth > MAX_JSON_DEPTH {
            return Err("JSON nesting depth exceeded".to_owned());
        }
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(depth + 1),
            Some(b'[') => self.parse_array(depth + 1),
            Some(b'"') => self.parse_string().map(JsonVal::Str),
            Some(b't') => self.expect_lit(b"true", JsonVal::Bool(true)),
            Some(b'f') => self.expect_lit(b"false", JsonVal::Bool(false)),
            Some(b'n') => self.expect_lit(b"null", JsonVal::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            Some(other) => Err(format!("unexpected JSON token 0x{other:02x}")),
            None => Err("unexpected EOF in JSON".to_owned()),
        }
    }

    fn expect_lit(&mut self, lit: &[u8], val: JsonVal) -> Result<JsonVal, String> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err("invalid JSON literal".to_owned())
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonVal, String> {
        self.pos += 1;
        let mut fields = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonVal::Object(fields));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err("expected string key in JSON object".to_owned());
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err("expected ':' in JSON object".to_owned());
            }
            self.pos += 1;
            let val = self.parse_value(depth)?;
            fields.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Object(fields));
                }
                _ => return Err("expected ',' or '}' in JSON object".to_owned()),
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonVal, String> {
        self.pos += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonVal::Array(items));
        }
        loop {
            let val = self.parse_value(depth)?;
            items.push(val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonVal::Array(items));
                }
                _ => return Err("expected ',' or ']' in JSON array".to_owned()),
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let slice = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| "truncated \\uXXXX escape".to_owned())?;
        let s = std::str::from_utf8(slice).map_err(|_| "invalid \\uXXXX escape".to_owned())?;
        let val = u16::from_str_radix(s, 16).map_err(|_| "invalid hex escape".to_owned())?;
        self.pos += 4;
        Ok(val)
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self
                    .bytes
                    .get(self.pos)
                    .ok_or_else(|| "unterminated JSON escape".to_owned())?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{08}'),
                    b'f' => out.push('\u{0C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                return Err("unpaired high surrogate".to_owned());
                            }
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err("invalid low surrogate".to_owned());
                            }
                            let cp = 0x10000
                                + ((u32::from(code) - 0xD800) << 10)
                                + (u32::from(low) - 0xDC00);
                            let ch = char::from_u32(cp)
                                .ok_or_else(|| "invalid Unicode scalar".to_owned())?;
                            out.push(ch);
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            return Err("unpaired low surrogate".to_owned());
                        } else {
                            let ch = char::from_u32(u32::from(code))
                                .ok_or_else(|| "invalid Unicode code point".to_owned())?;
                            out.push(ch);
                        }
                    }
                    _ => return Err("unsupported JSON escape".to_owned()),
                }
            } else if b < 0x20 {
                return Err("unescaped control character in JSON string".to_owned());
            } else if b < 0x80 {
                out.push(b as char);
                self.pos += 1;
            } else {
                let ch = self.input[self.pos..]
                    .chars()
                    .next()
                    .ok_or_else(|| "unexpected EOF in UTF-8 string".to_owned())?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("unterminated JSON string".to_owned())
    }

    fn parse_number(&mut self) -> Result<JsonVal, String> {
        let start = self.pos;
        let negative = if self.peek() == Some(b'-') {
            self.pos += 1;
            true
        } else {
            false
        };
        let digits_start = self.pos;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.pos == digits_start {
            return Err("invalid JSON number".to_owned());
        }
        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if self.peek().is_some_and(|b| b == b'e' || b == b'E') {
            is_float = true;
            self.pos += 1;
            if self.peek().is_some_and(|b| b == b'+' || b == b'-') {
                self.pos += 1;
            }
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        let raw = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid JSON number utf8".to_owned())?;
        if negative {
            return Ok(JsonVal::NegInt);
        }
        if is_float {
            let f = raw
                .parse::<f64>()
                .map_err(|_| "invalid JSON float".to_owned())?;
            if !f.is_finite() || f < 0.0 {
                return Err("non-finite or negative float".to_owned());
            }
            Ok(JsonVal::UInt(f as u64))
        } else {
            let n = raw
                .parse::<u64>()
                .map_err(|_| "JSON unsigned integer out of range".to_owned())?;
            Ok(JsonVal::UInt(n))
        }
    }
}

fn parse_drop_store_json(input: &str) -> Result<DropStore, String> {
    let mut parser = DropJsonParser::new(input);
    let root = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err("trailing characters after JSON root".to_owned());
    }
    let JsonVal::Object(fields) = root else {
        return Err("drop store root must be a JSON object".to_owned());
    };

    let mut store = DropStore::new();
    for (key, val) in fields {
        if key == "entries" {
            if let JsonVal::Array(items) = val {
                // Iterate in reverse so equal-timestamp entries preserve original newest-first order.
                for item in items.into_iter().rev() {
                    if let Some(entry) = parse_entry_object(item) {
                        store.add_entry(entry);
                    }
                }
            }
        }
    }
    Ok(store)
}

fn parse_entry_object(val: JsonVal) -> Option<DropEntry> {
    let JsonVal::Object(fields) = val else {
        return None;
    };
    let mut message_id = String::new();
    let mut sender_device = String::new();
    let mut target_device: Option<String> = None;
    let mut kind = AetherDropKind::Text;
    let mut text = String::new();
    let mut file_name: Option<String> = None;
    let mut file_size: Option<u64> = None;
    let mut sha256_hex: Option<String> = None;
    let mut timestamp_unix = 0u64;
    let mut from_self = false;

    for (k, v) in fields {
        match (k.as_str(), v) {
            ("message_id", JsonVal::Str(s)) => message_id = s,
            ("sender_device", JsonVal::Str(s)) => sender_device = s,
            ("target_device", JsonVal::Str(s)) => target_device = Some(s),
            ("target_device", JsonVal::Null) => target_device = None,
            ("kind", JsonVal::Str(s)) => {
                if let Some(parsed) = AetherDropKind::parse_str(&s) {
                    kind = parsed;
                }
            }
            ("text", JsonVal::Str(s)) => text = s,
            ("file_name", JsonVal::Str(s)) => file_name = Some(s),
            ("file_name", JsonVal::Null) => file_name = None,
            ("file_size", JsonVal::UInt(n)) => file_size = Some(n),
            ("file_size", JsonVal::Null | JsonVal::NegInt) => file_size = None,
            ("sha256_hex", JsonVal::Str(s)) => sha256_hex = Some(s),
            ("sha256_hex", JsonVal::Null) => sha256_hex = None,
            ("timestamp_unix", JsonVal::UInt(n)) => timestamp_unix = n,
            ("from_self", JsonVal::Bool(b)) => from_self = b,
            _ => {}
        }
    }

    DropEntry {
        message_id,
        sender_device,
        target_device,
        kind,
        text,
        file_name,
        file_size,
        sha256_hex,
        timestamp_unix,
        from_self,
    }
    .sanitized()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::protocol::AETHER_CONTROL_SCHEMA_VERSION;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_store_path(tag: &str) -> std::path::PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "velox_drop_store_{tag}_{}_{seq}.json",
            std::process::id()
        ))
    }

    fn make_entry(id: &str, ts: u64) -> DropEntry {
        DropEntry {
            message_id: id.to_owned(),
            sender_device: "Pixel-9".to_owned(),
            target_device: Some("Workstation".to_owned()),
            kind: AetherDropKind::Text,
            text: format!("payload-{id}"),
            file_name: None,
            file_size: None,
            sha256_hex: None,
            timestamp_unix: ts,
            from_self: false,
        }
    }

    #[test]
    fn dedup_ordering_and_cap_100_evicts_oldest() {
        let mut store = DropStore::new();
        assert!(store.is_empty());

        // Add 120 entries with increasing timestamps; newest 100 must survive.
        for i in 1u64..=120 {
            assert!(store.add_entry(make_entry(&format!("msg-{i:03}"), 1_700_000_000 + i)));
        }
        assert_eq!(store.len(), MAX_DROP_ENTRIES);
        let list = store.entries_newest_first();
        assert_eq!(list[0].message_id, "msg-120");
        assert_eq!(list[MAX_DROP_ENTRIES - 1].message_id, "msg-021");

        // Duplicate message_id rejected.
        assert!(!store.add_entry(make_entry("msg-120", 1_700_009_999)));
        assert_eq!(store.len(), MAX_DROP_ENTRIES);

        // Entry older than the 100th retained entry is not inserted.
        assert!(!store.add_entry(make_entry("msg-ancient", 1_600_000_000)));
        assert_eq!(store.len(), MAX_DROP_ENTRIES);

        store.clear();
        assert!(store.is_empty());
    }

    #[test]
    fn anti_bidi_control_sanitization_and_from_message() {
        let mut store = DropStore::new();
        let dirty = DropEntry {
            message_id: "  id-1\u{202E}\0 ".to_owned(),
            sender_device: "Admin\u{202E}\x07\nPC".to_owned(),
            target_device: Some("  \u{200B}Phone\tPro  ".to_owned()),
            kind: AetherDropKind::FileNotice,
            text: "Line1\nLine2\u{202E}\x00\x07\tTab".to_owned(),
            file_name: Some("report\u{202E}.pdf".to_owned()),
            file_size: Some(123_456),
            sha256_hex: Some("A".repeat(64)),
            timestamp_unix: 1_735_000_000,
            from_self: true,
        };
        assert!(store.add_entry(dirty));
        let stored = &store.entries_newest_first()[0];
        assert_eq!(stored.message_id, "id-1");
        assert_eq!(stored.sender_device, "Admin PC");
        assert_eq!(stored.target_device.as_deref(), Some("Phone Pro"));
        assert_eq!(stored.text, "Line1\nLine2\tTab");
        assert_eq!(stored.file_name.as_deref(), Some("report.pdf"));
        assert_eq!(stored.sha256_hex.as_deref(), Some("a".repeat(64).as_str()));

        // Path traversal file_name is stripped to None; invalid message_id rejected.
        let mut traversal = make_entry("msg-trav", 1_735_000_001);
        traversal.file_name = Some("../secret.txt".to_owned());
        assert!(store.add_entry(traversal));
        assert_eq!(store.entries_newest_first()[0].file_name, None);

        assert!(!store.add_entry(make_entry("   ", 1_735_000_002)));

        let wire = AetherDropMessage {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            message_id: "wire-42".to_owned(),
            sender_device: "Laptop".to_owned(),
            target_device: None,
            kind: AetherDropKind::Link,
            text: "https://velox.app".to_owned(),
            file_name: None,
            file_size: None,
            sha256_hex: None,
            timestamp_unix: 1_735_000_005,
        };
        assert!(store.add_entry(DropEntry::from_message(&wire, false)));
        assert_eq!(store.entries_newest_first()[0].message_id, "wire-42");
        assert_eq!(store.entries_newest_first()[0].kind, AetherDropKind::Link);
    }

    #[test]
    fn atomic_save_load_roundtrip_and_corrupt_fallback() {
        let path = temp_store_path("roundtrip");
        let mut store = DropStore::new();
        store.add_entry(DropEntry {
            message_id: "drop-a".to_owned(),
            sender_device: "Desktop".to_owned(),
            target_device: None,
            kind: AetherDropKind::ImageNotice,
            text: "Screenshot \"hero\" \\ ok\nSecond line".to_owned(),
            file_name: Some("hero_01.png".to_owned()),
            file_size: Some(9_876_543_210),
            sha256_hex: Some("0123456789abcdef".repeat(4)),
            timestamp_unix: 1_750_000_100,
            from_self: true,
        });
        store.add_entry(make_entry("drop-b", 1_750_000_050));

        store.save_to_path_atomic(&path).expect("save_to_path_atomic");
        let loaded = DropStore::load_from_path(&path);
        assert_eq!(loaded, store);
        assert_eq!(loaded.entries_newest_first()[0].file_size, Some(9_876_543_210));
        let _ = std::fs::remove_file(&path);

        // Missing or corrupt file gracefully yields empty store.
        let missing = temp_store_path("missing");
        assert!(DropStore::load_from_path(&missing).is_empty());

        let corrupt = temp_store_path("corrupt");
        std::fs::write(&corrupt, "{ broken json").expect("write corrupt");
        assert!(DropStore::load_from_path(&corrupt).is_empty());
        let _ = std::fs::remove_file(&corrupt);
    }

    #[cfg(windows)]
    #[test]
    fn rejects_junction_redirected_path_fail_closed() {
        let base = std::env::temp_dir().join(format!(
            "velox_drop_store_junction_{}_{}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let real_dir = base.join("real");
        let link_dir = base.join("link");
        std::fs::create_dir_all(&real_dir).expect("create real_dir");

        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link_dir)
            .arg(&real_dir)
            .status()
            .expect("invoke mklink /J");
        assert!(status.success(), "mklink /J should succeed");

        let mut store = DropStore::new();
        store.add_entry(make_entry("j-1", 1_750_000_200));

        // Saving through the junction must fail closed and leave real_dir untouched.
        let via_junction = link_dir.join(DROP_STORE_FILENAME);
        assert!(
            store.save_to_path_atomic(&via_junction).is_err(),
            "save_to_path_atomic must reject junction path"
        );
        assert!(!real_dir.join(DROP_STORE_FILENAME).exists());

        // Even if a valid store exists in real_dir, loading via junction must fail closed (empty).
        let direct = real_dir.join(DROP_STORE_FILENAME);
        store.save_to_path_atomic(&direct).expect("direct save succeeds");
        assert!(
            DropStore::load_from_path(&via_junction).is_empty(),
            "load_from_path must refuse junction path"
        );
        assert_eq!(DropStore::load_from_path(&direct), store);

        let _ = std::fs::remove_dir(&link_dir);
        let _ = std::fs::remove_dir_all(&base);
    }
}
