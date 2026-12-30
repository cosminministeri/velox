//! Zero-dependency unified Activity Feed model aggregating Clipboard, Notifications,
//! File transfers, Drop messages, and Calls across connected Velox devices.

use serde::{Deserialize, Serialize};

use crate::protocol::{AetherDropKind, AetherDropMessage, AetherNotificationBridge};
use crate::settings::is_forbidden_display_char;

/// Maximum number of items retained in [`ActivityFeed`].
pub const MAX_ACTIVITY_ITEMS: usize = 100;

const MAX_ID_BYTES: usize = 96;
const MAX_TITLE_CHARS: usize = 96;
const MAX_SUBTITLE_CHARS: usize = 160;
const MAX_DEVICE_BYTES: usize = 64;
const MAX_COPY_PAYLOAD_BYTES: usize = 16 * 1024;

/// Category of an event displayed in the unified Velox Activity Feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ActivityKind {
    Clipboard,
    Notification,
    File,
    Drop,
    Call,
}

impl ActivityKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Clipboard => "clipboard",
            Self::Notification => "notification",
            Self::File => "file",
            Self::Drop => "drop",
            Self::Call => "call",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "clipboard" => Some(Self::Clipboard),
            "notification" => Some(Self::Notification),
            "file" => Some(Self::File),
            "drop" => Some(Self::Drop),
            "call" => Some(Self::Call),
            _ => None,
        }
    }
}

/// Single entry in the unified Activity Feed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityItem {
    pub id: String,
    pub kind: ActivityKind,
    pub title: String,
    pub subtitle: String,
    pub copy_payload: Option<String>,
    pub source_device: String,
    pub timestamp_unix: u64,
}

impl ActivityItem {
    /// Constructs a [`ActivityKind::Clipboard`] item from copied UTF-8 text.
    pub fn from_clipboard(
        id: impl Into<String>,
        text: &str,
        source_device: &str,
        timestamp_unix: u64,
    ) -> Self {
        let preview = sanitize_preview_chars(text, MAX_SUBTITLE_CHARS);
        let title = if preview.is_empty() {
            "Clipboard".to_owned()
        } else {
            sanitize_preview_chars(&preview, MAX_TITLE_CHARS)
        };
        let clean_copy = sanitize_copy_payload(text);
        Self {
            id: id.into(),
            kind: ActivityKind::Clipboard,
            title,
            subtitle: preview,
            copy_payload: (!clean_copy.is_empty()).then_some(clean_copy),
            source_device: sanitize_device(source_device),
            timestamp_unix,
        }
    }

    /// Constructs a [`ActivityKind::Notification`] item from an incoming Android bridge notification.
    pub fn from_notification(notif: &AetherNotificationBridge, source_device: &str) -> Self {
        let app = sanitize_preview_chars(&notif.app_name, 40);
        let heading = sanitize_preview_chars(&notif.title, MAX_TITLE_CHARS);
        let title = match (app.is_empty(), heading.is_empty()) {
            (false, false) => sanitize_preview_chars(&format!("{app} · {heading}"), MAX_TITLE_CHARS),
            (false, true) => app,
            (true, false) => heading,
            (true, true) => "Notification".to_owned(),
        };
        let subtitle = sanitize_preview_chars(&notif.body, MAX_SUBTITLE_CHARS);
        let copy_src = if !notif.body.trim().is_empty() {
            notif.body.as_str()
        } else {
            notif.title.as_str()
        };
        let clean_copy = sanitize_copy_payload(copy_src);
        Self {
            id: format!("notif:{}", notif.notification_id),
            kind: ActivityKind::Notification,
            title,
            subtitle,
            copy_payload: (!clean_copy.is_empty()).then_some(clean_copy),
            source_device: sanitize_device(source_device),
            timestamp_unix: notif.timestamp_ms / 1000,
        }
    }

    /// Constructs a [`ActivityKind::Drop`] item from a wire [`AetherDropMessage`].
    pub fn from_drop(msg: &AetherDropMessage) -> Self {
        let (title, subtitle, copy_payload) = match msg.kind {
            AetherDropKind::Text => {
                let preview = sanitize_preview_chars(&msg.text, MAX_TITLE_CHARS);
                let clean_copy = sanitize_copy_payload(&msg.text);
                (
                    if preview.is_empty() {
                        "Drop Note".to_owned()
                    } else {
                        preview
                    },
                    sanitize_preview_chars(&msg.text, MAX_SUBTITLE_CHARS),
                    (!clean_copy.is_empty()).then_some(clean_copy),
                )
            }
            AetherDropKind::Link => {
                let link = sanitize_preview_chars(&msg.text, MAX_SUBTITLE_CHARS);
                let clean_copy = sanitize_copy_payload(&msg.text);
                (
                    "Shared Link".to_owned(),
                    link,
                    (!clean_copy.is_empty()).then_some(clean_copy),
                )
            }
            AetherDropKind::FileNotice | AetherDropKind::ImageNotice => {
                let fname = msg
                    .file_name
                    .as_deref()
                    .map(|n| sanitize_preview_chars(n, MAX_TITLE_CHARS))
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| {
                        if msg.kind == AetherDropKind::ImageNotice {
                            "Image".to_owned()
                        } else {
                            "File".to_owned()
                        }
                    });
                let size_part = msg.file_size.map(format_human_bytes).unwrap_or_default();
                let caption = sanitize_preview_chars(&msg.text, MAX_SUBTITLE_CHARS);
                let sub = match (size_part.is_empty(), caption.is_empty()) {
                    (false, false) => {
                        sanitize_preview_chars(&format!("{size_part} · {caption}"), MAX_SUBTITLE_CHARS)
                    }
                    (false, true) => size_part,
                    (true, false) => caption,
                    (true, true) => fname.clone(),
                };
                let copy = msg
                    .file_name
                    .as_deref()
                    .map(sanitize_copy_payload)
                    .filter(|s| !s.is_empty());
                (fname, sub, copy)
            }
        };

        Self {
            id: format!("drop:{}", msg.message_id),
            kind: ActivityKind::Drop,
            title,
            subtitle,
            copy_payload,
            source_device: sanitize_device(&msg.sender_device),
            timestamp_unix: msg.timestamp_unix,
        }
    }

    /// Constructs a [`ActivityKind::File`] item for a completed or offered file transfer.
    pub fn from_file(
        id: impl Into<String>,
        file_name: &str,
        size_bytes: u64,
        source_device: &str,
        incoming: bool,
        timestamp_unix: u64,
    ) -> Self {
        let clean_name = sanitize_preview_chars(file_name, MAX_TITLE_CHARS);
        let title = if clean_name.is_empty() {
            "File Transfer".to_owned()
        } else {
            clean_name.clone()
        };
        let dir = if incoming { "Received" } else { "Sent" };
        let subtitle = format!("{dir} · {}", format_human_bytes(size_bytes));
        Self {
            id: id.into(),
            kind: ActivityKind::File,
            title,
            subtitle,
            copy_payload: (!clean_name.is_empty()).then_some(clean_name),
            source_device: sanitize_device(source_device),
            timestamp_unix,
        }
    }

    /// Constructs a [`ActivityKind::Call`] item for an incoming/missed call event.
    pub fn from_call(
        id: impl Into<String>,
        peer_device: &str,
        summary: &str,
        timestamp_unix: u64,
    ) -> Self {
        let title = sanitize_preview_chars(summary, MAX_TITLE_CHARS);
        Self {
            id: id.into(),
            kind: ActivityKind::Call,
            title: if title.is_empty() {
                "Call".to_owned()
            } else {
                title
            },
            subtitle: sanitize_preview_chars(peer_device, MAX_SUBTITLE_CHARS),
            copy_payload: None,
            source_device: sanitize_device(peer_device),
            timestamp_unix,
        }
    }

    fn sanitized(self) -> Option<Self> {
        let id = sanitize_id(&self.id)?;
        let title = sanitize_preview_chars(&self.title, MAX_TITLE_CHARS);
        let subtitle = sanitize_preview_chars(&self.subtitle, MAX_SUBTITLE_CHARS);
        let copy_payload = self
            .copy_payload
            .as_deref()
            .map(sanitize_copy_payload)
            .filter(|s| !s.is_empty());
        let source_device = sanitize_device(&self.source_device);

        Some(Self {
            id,
            kind: self.kind,
            title,
            subtitle,
            copy_payload,
            source_device,
            timestamp_unix: self.timestamp_unix,
        })
    }
}

/// Bounded, deduplicated, newest-first unified activity feed (max `100` items).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActivityFeed {
    items: Vec<ActivityItem>,
}

impl ActivityFeed {
    pub fn new() -> Self {
        Self { items: Vec::new() }
    }

    /// Pushes a sanitized [`ActivityItem`] into the feed, deduplicating by `id`, maintaining
    /// newest-first order, and capping at [`MAX_ACTIVITY_ITEMS`] (`100`).
    pub fn push(&mut self, item: ActivityItem) -> bool {
        let Some(clean) = item.sanitized() else {
            return false;
        };
        if self.items.iter().any(|existing| existing.id == clean.id) {
            return false;
        }
        let pos = self
            .items
            .iter()
            .position(|existing| clean.timestamp_unix >= existing.timestamp_unix)
            .unwrap_or(self.items.len());
        if pos >= MAX_ACTIVITY_ITEMS {
            return false;
        }
        self.items.insert(pos, clean);
        if self.items.len() > MAX_ACTIVITY_ITEMS {
            self.items.truncate(MAX_ACTIVITY_ITEMS);
        }
        true
    }

    /// Returns all retained items sorted newest-first.
    pub fn items(&self) -> &[ActivityItem] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// Filters items by optional [`ActivityKind`] and case-insensitive substring match against
    /// `title`, `subtitle`, and `source_device`. Returned references preserve newest-first order.
    pub fn filter(&self, kind_filter: Option<ActivityKind>, query: &str) -> Vec<&ActivityItem> {
        let needle = query.trim().to_lowercase();
        self.items
            .iter()
            .filter(|item| {
                if let Some(k) = kind_filter {
                    if item.kind != k {
                        return false;
                    }
                }
                if needle.is_empty() {
                    return true;
                }
                item.title.to_lowercase().contains(&needle)
                    || item.subtitle.to_lowercase().contains(&needle)
                    || item.source_device.to_lowercase().contains(&needle)
            })
            .collect()
    }
}

fn sanitize_id(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len().min(MAX_ID_BYTES));
    for ch in raw.trim().chars() {
        if is_forbidden_display_char(ch) || ch.is_whitespace() {
            continue;
        }
        if out.len() + ch.len_utf8() > MAX_ID_BYTES {
            break;
        }
        out.push(ch);
    }
    (!out.is_empty()).then_some(out)
}

fn sanitize_device(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_DEVICE_BYTES));
    let mut last_space = false;
    for ch in raw.chars() {
        if matches!(ch, '\n' | '\r' | '\t')
            || (!is_forbidden_display_char(ch) && ch.is_whitespace())
        {
            if !out.is_empty() && !last_space {
                if out.len() + 1 > MAX_DEVICE_BYTES {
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
        if out.len() + ch.len_utf8() > MAX_DEVICE_BYTES {
            break;
        }
        out.push(ch);
        last_space = false;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    if out.is_empty() {
        "Unknown".to_owned()
    } else {
        out
    }
}

fn sanitize_preview_chars(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars * 4));
    let mut count = 0usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        if matches!(ch, '\n' | '\r' | '\t')
            || (!is_forbidden_display_char(ch) && ch.is_whitespace())
        {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if is_forbidden_display_char(ch) {
            continue;
        }
        if pending_space {
            if count + 1 >= max_chars {
                truncated = true;
                break;
            }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count >= max_chars {
            truncated = true;
            break;
        }
        out.push(ch);
        count += 1;
    }

    if truncated && max_chars > 0 {
        while out.chars().count() >= max_chars {
            out.pop();
        }
        out.push('…');
    }
    out
}

fn sanitize_copy_payload(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_COPY_PAYLOAD_BYTES));
    for ch in raw.chars() {
        let keep = matches!(ch, '\n' | '\r' | '\t') || !is_forbidden_display_char(ch);
        if !keep {
            continue;
        }
        if out.len() + ch.len_utf8() > MAX_COPY_PAYLOAD_BYTES {
            break;
        }
        out.push(ch);
    }
    out
}

fn format_human_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    const GB: u64 = 1024 * MB;
    if bytes >= GB {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{AetherNotificationAction, AETHER_CONTROL_SCHEMA_VERSION};

    #[test]
    fn activity_kind_string_roundtrip() {
        for (kind, wire) in [
            (ActivityKind::Clipboard, "clipboard"),
            (ActivityKind::Notification, "notification"),
            (ActivityKind::File, "file"),
            (ActivityKind::Drop, "drop"),
            (ActivityKind::Call, "call"),
        ] {
            assert_eq!(kind.as_str(), wire);
            assert_eq!(ActivityKind::parse_str(wire), Some(kind));
            assert_eq!(ActivityKind::parse_str(&wire.to_ascii_uppercase()), Some(kind));
        }
        assert_eq!(ActivityKind::parse_str("other"), None);
    }

    #[test]
    fn feed_dedup_cap_100_and_newest_first_order() {
        let mut feed = ActivityFeed::new();
        for i in 1u64..=115 {
            let item = ActivityItem::from_clipboard(
                format!("clip-{i:03}"),
                &format!("Snippet number {i}"),
                "Pixel-9",
                1_700_000_000 + i,
            );
            assert!(feed.push(item));
        }
        assert_eq!(feed.len(), MAX_ACTIVITY_ITEMS);
        assert_eq!(feed.items()[0].id, "clip-115");
        assert_eq!(feed.items()[MAX_ACTIVITY_ITEMS - 1].id, "clip-016");

        // Duplicate id rejected.
        assert!(!feed.push(ActivityItem::from_clipboard(
            "clip-115",
            "Duplicate",
            "Pixel-9",
            1_700_009_999,
        )));
        assert_eq!(feed.len(), MAX_ACTIVITY_ITEMS);

        // Empty id rejected.
        assert!(!feed.push(ActivityItem::from_clipboard(
            "   ",
            "Ignored",
            "Pixel-9",
            1_700_009_999,
        )));

        feed.clear();
        assert!(feed.is_empty());
    }

    #[test]
    fn constructors_and_case_insensitive_filter() {
        let mut feed = ActivityFeed::new();

        let clip = ActivityItem::from_clipboard(
            "clip-1",
            "cargo test --workspace\n\u{202E}hidden",
            "Workstation-PC",
            100,
        );
        let notif = ActivityItem::from_notification(
            &AetherNotificationBridge {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                notification_id: "n-7".to_owned(),
                action: AetherNotificationAction::Posted,
                app_name: "WhatsApp".to_owned(),
                package_name: "com.whatsapp".to_owned(),
                title: "Marco".to_owned(),
                body: "Ci vediamo al bar alle 18".to_owned(),
                timestamp_ms: 200_500,
                reply_text: None,
            },
            "Pixel-9",
        );
        let drop_item = ActivityItem::from_drop(&AetherDropMessage {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            message_id: "d-9".to_owned(),
            sender_device: "MacBook-Air".to_owned(),
            target_device: None,
            kind: AetherDropKind::Link,
            text: "https://velox.app/changelog".to_owned(),
            file_name: None,
            file_size: None,
            sha256_hex: None,
            timestamp_unix: 300,
        });
        let file_item = ActivityItem::from_file(
            "file-3",
            "design_spec.pdf",
            2_621_440,
            "Pixel-9",
            true,
            250,
        );
        let call_item = ActivityItem::from_call("call-1", "Pixel-9", "Incoming call · Luca", 150);

        assert!(feed.push(clip));
        assert!(feed.push(notif));
        assert!(feed.push(drop_item));
        assert!(feed.push(file_item));
        assert!(feed.push(call_item));

        // Sorted newest-first: drop (300), file (250), notif (200), call (150), clip (100).
        let ids: Vec<&str> = feed.items().iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, vec!["drop:d-9", "file-3", "notif:n-7", "call-1", "clip-1"]);

        // Anti-Bidi stripped from clipboard item.
        assert!(!feed.items()[4].title.contains('\u{202E}'));

        // Kind filter only.
        let drops = feed.filter(Some(ActivityKind::Drop), "");
        assert_eq!(drops.len(), 1);
        assert_eq!(drops[0].copy_payload.as_deref(), Some("https://velox.app/changelog"));

        // Case-insensitive query matching title, subtitle, and source_device.
        let by_device = feed.filter(None, "pixel-9");
        assert_eq!(by_device.len(), 3);
        assert_eq!(by_device[0].id, "file-3");
        assert_eq!(by_device[1].id, "notif:n-7");
        assert_eq!(by_device[2].id, "call-1");

        let by_subtitle = feed.filter(Some(ActivityKind::Notification), "BAR ALLE 18");
        assert_eq!(by_subtitle.len(), 1);
        assert_eq!(by_subtitle[0].id, "notif:n-7");

        let by_title = feed.filter(Some(ActivityKind::File), "DESIGN_SPEC");
        assert_eq!(by_title.len(), 1);
        assert!(by_title[0].subtitle.contains("2.5 MB"));
    }
}
