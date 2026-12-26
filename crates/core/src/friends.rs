use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::Read as _;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::security::{constant_time_eq, normalize_fingerprint, sha256_hex, SecurityError};

pub const MAX_FRIENDS: usize = 64;
pub const MAX_FRIEND_CODE_BYTES: usize = 2048;
pub const MAX_FRIENDS_STORE_BYTES: usize = 256 * 1024;
pub const USER_TAG_DIGITS: usize = 5;

const USER_NAME_MIN_LEN: usize = 3;
const USER_NAME_MAX_LEN: usize = 24;
const USER_TAG_SPACE: u64 = 100_000;
const USER_TAG_PERM_STEP: u64 = 79_193;
const FRIEND_SECRET_ALPHABET: &[u8] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
const MAX_VELOX_ID_BYTES: usize = 64;
const MAX_FRIEND_NAME_BYTES: usize = 128;
const MAX_FRIEND_SECRET_BYTES: usize = 128;
const MAX_FRIEND_OS_BYTES: usize = 32;
const MAX_ENDPOINT_FIELD_BYTES: usize = 256;
const MAX_JSON_DEPTH: usize = 16;

static TAG_FALLBACK_NONCE: AtomicU64 = AtomicU64::new(1);

/// Sanitizes an arbitrary string into a valid Velox username (`3..=24` ASCII alphanumeric / `_` / `-`,
/// starting with ASCII alphanumeric), falling back to `"VeloxUser"` if shorter than 3 chars.
pub fn sanitize_username(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    let stripped = cleaned.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
    let truncated: String = stripped.chars().take(USER_NAME_MAX_LEN).collect();
    if truncated.len() < USER_NAME_MIN_LEN {
        "VeloxUser".to_owned()
    } else {
        truncated
    }
}

/// Validates a user-supplied Velox username (`3..=24` chars, starts with ASCII alphanumeric,
/// all chars ASCII alphanumeric / `_` / `-`). Returns the trimmed validated username.
pub fn validate_username(raw: &str) -> Result<String, String> {
    if raw.chars().any(char::is_control) {
        return Err("username must not contain control characters".to_owned());
    }
    let trimmed = raw.trim();
    if trimmed.len() < USER_NAME_MIN_LEN || trimmed.len() > USER_NAME_MAX_LEN {
        return Err(format!(
            "username must be {USER_NAME_MIN_LEN}..={USER_NAME_MAX_LEN} characters"
        ));
    }
    let Some(first) = trimmed.as_bytes().first() else {
        return Err("username must not be empty".to_owned());
    };
    if !first.is_ascii_alphanumeric() {
        return Err("username must start with an ASCII letter or digit".to_owned());
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(
            "username must contain only ASCII letters, digits, '_' or '-'".to_owned(),
        );
    }
    Ok(trimmed.to_owned())
}

/// Parses `<username>#<5digits>` (e.g. `"Alice#12345"` -> `Some(("Alice", "12345"))`),
/// strictly validating both the username and exact 5 ASCII digits.
pub fn parse_user_tag(raw: &str) -> Option<(String, String)> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    let (user_part, code_part) = trimmed.split_once('#')?;
    if user_part.bytes().any(|b| b.is_ascii_whitespace()) {
        return None;
    }
    let username = validate_username(user_part).ok()?;
    if code_part.len() != USER_TAG_DIGITS || !code_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((username, code_part.to_owned()))
}

/// Formats a canonical Parsec-style user tag (`"{username}#{code5}"`).
pub fn format_user_tag(username: &str, code5: &str) -> String {
    format!("{username}#{code5}")
}

/// Generates a globally-unique, non-repeating 5-digit discriminator (`"00000"`..=`"99999"`) using
/// a full-period bijective permutation `(seed + step * 79_193) % 100_000` seeded from
/// `SHA-256(cert_sha256 || b":" || random_16B_salt)`.
///
/// Never returns any code that matches `avoid_codes` or forms a case-insensitive collision with
/// `avoid_tags` for `username`.
pub fn generate_unique_discriminator(
    cert_sha256: &str,
    username: &str,
    avoid_tags: &[String],
    avoid_codes: &[String],
) -> String {
    let clean_user = validate_username(username).unwrap_or_else(|_| sanitize_username(username));
    let raw_user_trimmed = username.trim();
    let mut forbidden: HashSet<u32> = HashSet::with_capacity(avoid_tags.len() + avoid_codes.len());

    for code in avoid_codes {
        let c = code.trim();
        if c.len() == USER_TAG_DIGITS && c.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(val) = c.parse::<u32>() {
                forbidden.insert(val);
            }
        }
    }
    for tag in avoid_tags {
        if let Some((u, c)) = parse_user_tag(tag) {
            if u.eq_ignore_ascii_case(&clean_user) || u.eq_ignore_ascii_case(raw_user_trimmed) {
                if let Ok(val) = c.parse::<u32>() {
                    forbidden.insert(val);
                }
            }
        } else if let Some((u, c)) = tag.trim().split_once('#') {
            if (u.eq_ignore_ascii_case(&clean_user) || u.eq_ignore_ascii_case(raw_user_trimmed))
                && c.len() == USER_TAG_DIGITS
                && c.bytes().all(|b| b.is_ascii_digit())
            {
                if let Ok(val) = c.parse::<u32>() {
                    forbidden.insert(val);
                }
            }
        }
    }

    let mut salt = [0u8; 16];
    if getrandom::getrandom(&mut salt).is_err() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0u128, |d| d.as_nanos());
        let seq = TAG_FALLBACK_NONCE.fetch_add(1, Ordering::Relaxed);
        let fallback_lo = (nanos as u64) ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let fallback_hi = ((nanos >> 64) as u64) ^ u64::from(std::process::id());
        salt[..8].copy_from_slice(&fallback_lo.to_le_bytes());
        salt[8..].copy_from_slice(&fallback_hi.to_le_bytes());
    }

    let mut hasher = Sha256::new();
    hasher.update(cert_sha256.trim().as_bytes());
    hasher.update(b":");
    hasher.update(salt);
    let digest = hasher.finalize();
    let seed = u64::from_be_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ]) % USER_TAG_SPACE;

    for step in 0..USER_TAG_SPACE {
        let val = ((seed + step * USER_TAG_PERM_STEP) % USER_TAG_SPACE) as u32;
        if !forbidden.contains(&val) {
            return format!("{val:05}");
        }
    }

    format!("{seed:05}")
}

/// Derives an 8-hex-character visual MITM verification code (`XXXX-XXXX`, e.g. `A3F9-8B2C`)
/// from the first 8 uppercase hex chars of a peer's TLS certificate SHA-256 fingerprint.
pub fn derive_security_check_code(cert_sha256: &str) -> String {
    let normalized =
        normalize_fingerprint(cert_sha256).unwrap_or_else(|_| sha256_hex(cert_sha256.as_bytes()));
    let upper = normalized[..8].to_ascii_uppercase();
    format!("{}-{}", &upper[0..4], &upper[4..8])
}

/// Derives a deterministic, self-sovereign Velox ID (`VLX-XXXX-XXXX`) from the first
/// 8 uppercase hex digits of a host's TLS certificate SHA-256 fingerprint.
pub fn derive_velox_id(cert_sha256: &str) -> String {
    let normalized =
        normalize_fingerprint(cert_sha256).unwrap_or_else(|_| sha256_hex(cert_sha256.as_bytes()));
    let upper = normalized[..8].to_ascii_uppercase();
    format!("VLX-{}-{}", &upper[0..4], &upper[4..8])
}

/// Generates a high-entropy 16-character base32 friend secret (`XXXX-XXXX-XXXX-XXXX`, 80 bits).
pub fn generate_friend_secret() -> Result<String, SecurityError> {
    let mut raw = [0u8; 16];
    getrandom::getrandom(&mut raw).map_err(|e| SecurityError::Rng(e.to_string()))?;
    let mut secret = String::with_capacity(19);
    for (idx, byte) in raw.iter().enumerate() {
        if idx > 0 && idx.is_multiple_of(4) {
            secret.push('-');
        }
        let ch = FRIEND_SECRET_ALPHABET[usize::from(*byte) % FRIEND_SECRET_ALPHABET.len()] as char;
        secret.push(ch);
    }
    Ok(secret)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FriendAccess {
    /// Direct unattended connection without an approval prompt.
    Unattended,
    /// Shows a Parsec-style Accept / View-Only / Deny prompt on the host.
    AskApproval,
    /// Read-only viewing; remote input events are silently dropped by the host.
    ViewOnly,
}

impl FriendAccess {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Unattended => "unattended",
            Self::AskApproval => "ask_approval",
            Self::ViewOnly => "view_only",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "unattended" => Some(Self::Unattended),
            "ask_approval" | "ask" => Some(Self::AskApproval),
            "view_only" | "viewonly" => Some(Self::ViewOnly),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FriendEntry {
    pub velox_id: String,
    #[serde(default)]
    pub user_tag: Option<String>,
    pub name: String,
    pub cert_sha256: String,
    pub friend_secret: String,
    pub access: FriendAccess,
    pub os: String,
    pub port: u16,
    pub lan_ip: Option<String>,
    pub public_endpoint: Option<String>,
    pub tailscale_ip: Option<String>,
    pub signaling_server: Option<String>,
    #[serde(default)]
    pub mac_address: Option<String>,
    #[serde(default)]
    pub inbox_pubkey: Option<String>,
}

fn clean_opt_field(value: Option<String>) -> Option<String> {
    value
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn validate_endpoint_field(value: &str, label: &str) -> Result<(), String> {
    if value.is_empty()
        || value.len() > MAX_ENDPOINT_FIELD_BYTES
        || value
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@'))
    {
        return Err(format!("invalid {label}"));
    }
    Ok(())
}

impl FriendEntry {
    pub fn validate(&self) -> Result<(), String> {
        if self.velox_id.is_empty()
            || self.velox_id.len() > MAX_VELOX_ID_BYTES
            || !self
                .velox_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err("invalid velox_id".to_owned());
        }
        if let Some(ref tag) = self.user_tag {
            if tag.chars().any(char::is_control)
                || tag.trim() != tag
                || parse_user_tag(tag).is_none()
            {
                return Err("invalid user_tag".to_owned());
            }
        }
        if self.name.is_empty()
            || self.name.len() > MAX_FRIEND_NAME_BYTES
            || self.name.chars().any(char::is_control)
        {
            return Err("invalid friend name".to_owned());
        }
        normalize_fingerprint(&self.cert_sha256).map_err(|_| "invalid cert_sha256".to_owned())?;
        if self.friend_secret.len() < 4
            || self.friend_secret.len() > MAX_FRIEND_SECRET_BYTES
            || self
                .friend_secret
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            return Err("invalid friend_secret".to_owned());
        }
        if self.os.is_empty()
            || self.os.len() > MAX_FRIEND_OS_BYTES
            || self.os.chars().any(char::is_control)
        {
            return Err("invalid os".to_owned());
        }
        if self.port == 0 {
            return Err("port must be non-zero".to_owned());
        }
        if let Some(ref lan) = self.lan_ip {
            validate_endpoint_field(lan, "lan_ip")?;
        }
        if let Some(ref pub_ep) = self.public_endpoint {
            validate_endpoint_field(pub_ep, "public_endpoint")?;
        }
        if let Some(ref ts) = self.tailscale_ip {
            validate_endpoint_field(ts, "tailscale_ip")?;
        }
        if let Some(ref sig) = self.signaling_server {
            validate_endpoint_field(sig, "signaling_server")?;
        }
        if let Some(ref mac) = self.mac_address {
            if crate::wol::normalize_mac_address(mac).is_none() {
                return Err("invalid mac_address".to_owned());
            }
        }
        if let Some(ref ipk) = self.inbox_pubkey {
            crate::cloud_signaling::validate_inbox_pubkey_b64(ipk)
                .map_err(|_| "invalid inbox_pubkey".to_owned())?;
        }
        Ok(())
    }

    fn normalized(mut self) -> Result<Self, String> {
        self.velox_id = self.velox_id.trim().to_owned();
        self.user_tag = clean_opt_field(self.user_tag);
        self.name = self.name.trim().to_owned();
        self.cert_sha256 =
            normalize_fingerprint(&self.cert_sha256).map_err(|_| "invalid cert_sha256".to_owned())?;
        self.friend_secret = self.friend_secret.trim().to_owned();
        self.os = self.os.trim().to_owned();
        self.lan_ip = clean_opt_field(self.lan_ip);
        self.public_endpoint = clean_opt_field(self.public_endpoint);
        self.tailscale_ip = clean_opt_field(self.tailscale_ip);
        self.signaling_server = clean_opt_field(self.signaling_server);
        self.mac_address = self
            .mac_address
            .as_deref()
            .and_then(crate::wol::normalize_mac_address);
        self.inbox_pubkey = clean_opt_field(self.inbox_pubkey);
        self.validate()?;
        Ok(self)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FriendsStore {
    pub entries: Vec<FriendEntry>,
}

fn is_local_guest_invite(entry: &FriendEntry) -> bool {
    entry.velox_id.starts_with("INV-") || entry.os.eq_ignore_ascii_case("invite")
}

fn access_rank(access: FriendAccess) -> u8 {
    match access {
        FriendAccess::Unattended => 3,
        FriendAccess::AskApproval => 2,
        FriendAccess::ViewOnly => 1,
    }
}

impl FriendsStore {
    /// Loads a friends store from JSON. Returns an empty store if the file is absent,
    /// exceeds 256 KiB, or is corrupt.
    pub fn load(path: &Path) -> Self {
        let Ok(file) = std::fs::File::open(path) else {
            return Self::default();
        };
        if file
            .metadata()
            .is_ok_and(|meta| meta.len() > MAX_FRIENDS_STORE_BYTES as u64)
        {
            tracing::warn!(
                path = %path.display(),
                "ignoring oversized friends store"
            );
            return Self::default();
        }
        let mut raw = Vec::new();
        let mut limited = file.take((MAX_FRIENDS_STORE_BYTES + 1) as u64);
        if limited.read_to_end(&mut raw).is_err() || raw.len() > MAX_FRIENDS_STORE_BYTES {
            tracing::warn!(path = %path.display(), "failed to read friends store within cap");
            return Self::default();
        }
        let Ok(text) = std::str::from_utf8(&raw) else {
            tracing::warn!(path = %path.display(), "friends store contains invalid UTF-8");
            return Self::default();
        };
        match parse_friends_store_json(text) {
            Ok(store) => store,
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "ignoring corrupt friends store");
                Self::default()
            }
        }
    }

    /// Atomically persists the friends store to JSON with `0o600` permissions on Unix.
    pub fn save(&self, path: &Path) -> Result<(), std::io::Error> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let json = serialize_friends_store_json(self);
        write_secret_file_atomic(path, json.as_bytes())
    }

    /// Inserts or updates a friend entry deduplicated by `velox_id` (and automatically cleaning
    /// superseded duplicate/guest entries for the same device when granting `Unattended` access),
    /// respecting [`MAX_FRIENDS`].
    pub fn upsert(&mut self, entry: FriendEntry) -> Result<(), String> {
        let mut clean = entry.normalized()?;
        let incoming_is_invite = is_local_guest_invite(&clean);

        if clean.mac_address.is_none() {
            clean.mac_address = self
                .entries
                .iter()
                .find(|e| e.velox_id.eq_ignore_ascii_case(&clean.velox_id))
                .and_then(|e| e.mac_address.as_deref())
                .and_then(crate::wol::normalize_mac_address);
        }
        if clean.inbox_pubkey.is_none() {
            clean.inbox_pubkey = self
                .entries
                .iter()
                .find(|e| e.velox_id.eq_ignore_ascii_case(&clean.velox_id))
                .and_then(|e| e.inbox_pubkey.clone());
        }

        if !incoming_is_invite && clean.access == FriendAccess::Unattended {
            let mut preserved_mac = clean.mac_address.clone();
            let mut preserved_inbox_pubkey = clean.inbox_pubkey.clone();
            // Deduplicate lower-privilege RemoteFriend duplicates for the exact same remote device
            // (preserving `INV-*` LocalInvite auth secrets so incoming peers are never broken).
            self.entries.retain(|existing| {
                if existing.velox_id.eq_ignore_ascii_case(&clean.velox_id)
                    || is_local_guest_invite(existing)
                {
                    return true;
                }
                let same_tag = clean.user_tag.as_deref().is_some_and(|clean_tag| {
                    existing
                        .user_tag
                        .as_deref()
                        .is_some_and(|ex_tag| ex_tag.eq_ignore_ascii_case(clean_tag))
                });
                let same_device = existing
                    .cert_sha256
                    .eq_ignore_ascii_case(&clean.cert_sha256)
                    || existing.name.eq_ignore_ascii_case(&clean.name)
                    || same_tag;
                let drop_entry =
                    same_device && access_rank(existing.access) <= access_rank(clean.access);
                if drop_entry {
                    if preserved_mac.is_none() {
                        preserved_mac = existing
                            .mac_address
                            .as_deref()
                            .and_then(crate::wol::normalize_mac_address);
                    }
                    if preserved_inbox_pubkey.is_none() {
                        preserved_inbox_pubkey = existing.inbox_pubkey.clone();
                    }
                }
                !drop_entry
            });
            clean.mac_address = preserved_mac;
            clean.inbox_pubkey = preserved_inbox_pubkey;
        }

        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|e| e.velox_id.eq_ignore_ascii_case(&clean.velox_id))
        {
            *existing = clean;
            return Ok(());
        }
        if self.entries.len() >= MAX_FRIENDS {
            return Err(format!(
                "friends store reached maximum capacity ({MAX_FRIENDS})"
            ));
        }
        self.entries.push(clean);
        Ok(())
    }

    pub fn remove(&mut self, velox_id: &str) -> bool {
        let target = velox_id.trim();
        let before = self.entries.len();
        self.entries
            .retain(|e| !e.velox_id.eq_ignore_ascii_case(target));
        self.entries.len() != before
    }

    /// Searches for a friend by secret using constant-time comparison across all entries
    /// without short-circuiting.
    pub fn find_by_secret(&self, secret: &str) -> Option<&FriendEntry> {
        let candidate = secret.trim();
        if candidate.is_empty() {
            return None;
        }
        let mut matched: Option<&FriendEntry> = None;
        for entry in &self.entries {
            let is_eq = constant_time_eq(entry.friend_secret.as_bytes(), candidate.as_bytes());
            if is_eq && matched.is_none() {
                matched = Some(entry);
            }
        }
        matched
    }

    pub fn find_by_id(&self, velox_id: &str) -> Option<&FriendEntry> {
        let target = velox_id.trim();
        self.entries
            .iter()
            .find(|e| e.velox_id.eq_ignore_ascii_case(target))
    }

    pub fn find_by_tag(&self, tag: &str) -> Option<&FriendEntry> {
        let target = tag.trim();
        if target.is_empty() {
            return None;
        }
        self.entries.iter().find(|e| {
            e.user_tag
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case(target))
        })
    }
}

/// Encodes a validated [`FriendEntry`] into a shareable `velox://friend?...` URI.
pub fn encode_friend_code(entry: &FriendEntry) -> Result<String, SecurityError> {
    let clean = entry
        .clone()
        .normalized()
        .map_err(SecurityError::InvalidPairingUri)?;

    let mut uri = format!(
        "velox://friend?id={}&name={}&fp={}&key={}&os={}&port={}",
        percent_encode_component(&clean.velox_id),
        percent_encode_component(&clean.name),
        clean.cert_sha256,
        percent_encode_component(&clean.friend_secret),
        percent_encode_component(&clean.os),
        clean.port,
    );
    if let Some(ref lan) = clean.lan_ip {
        let _ = write!(&mut uri, "&lan={}", percent_encode_component(lan));
    }
    if let Some(ref pub_ep) = clean.public_endpoint {
        let _ = write!(&mut uri, "&pub={}", percent_encode_component(pub_ep));
    }
    if let Some(ref ts) = clean.tailscale_ip {
        let _ = write!(&mut uri, "&ts={}", percent_encode_component(ts));
    }
    if let Some(ref sig) = clean.signaling_server {
        let _ = write!(&mut uri, "&sig={}", percent_encode_component(sig));
    }
    if let Some(ref tag) = clean.user_tag {
        let _ = write!(&mut uri, "&tag={}", percent_encode_component(tag));
    }
    if let Some(ref mac) = clean.mac_address {
        let _ = write!(&mut uri, "&mac={}", percent_encode_component(mac));
    }
    if let Some(ref ipk) = clean.inbox_pubkey {
        let _ = write!(&mut uri, "&ipk={}", percent_encode_component(ipk));
    }
    if clean.access != FriendAccess::AskApproval {
        let _ = write!(&mut uri, "&access={}", clean.access.as_str());
    }

    if uri.len() > MAX_FRIEND_CODE_BYTES {
        return Err(SecurityError::InvalidPairingUri(format!(
            "friend code exceeds {MAX_FRIEND_CODE_BYTES} bytes"
        )));
    }
    Ok(uri)
}

/// Parses and validates a `velox://friend?...` URI into a [`FriendEntry`].
pub fn decode_friend_code(uri: &str) -> Result<FriendEntry, SecurityError> {
    if uri.len() > MAX_FRIEND_CODE_BYTES {
        return Err(SecurityError::InvalidPairingUri(format!(
            "friend code exceeds {MAX_FRIEND_CODE_BYTES} bytes"
        )));
    }
    if uri.chars().any(char::is_control) {
        return Err(SecurityError::InvalidPairingUri(
            "friend code contains control characters".to_owned(),
        ));
    }
    let trimmed = uri.trim();
    let query = trimmed.strip_prefix("velox://friend?").ok_or_else(|| {
        SecurityError::InvalidPairingUri("missing velox://friend? prefix".to_owned())
    })?;

    let mut id: Option<String> = None;
    let mut tag: Option<String> = None;
    let mut name: Option<String> = None;
    let mut fp: Option<String> = None;
    let mut key: Option<String> = None;
    let mut os: Option<String> = None;
    let mut port: Option<u16> = None;
    let mut lan: Option<String> = None;
    let mut pub_ep: Option<String> = None;
    let mut ts: Option<String> = None;
    let mut sig: Option<String> = None;
    let mut mac: Option<String> = None;
    let mut ipk: Option<String> = None;
    let mut access = FriendAccess::AskApproval;
    let mut seen_keys = HashSet::new();

    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            return Err(SecurityError::InvalidPairingUri(
                "malformed query pair".to_owned(),
            ));
        };
        if !seen_keys.insert(k) {
            return Err(SecurityError::InvalidPairingUri(format!(
                "duplicate query parameter '{k}'"
            )));
        }
        match k {
            "id" => id = Some(percent_decode_component(v)?),
            "name" => name = Some(percent_decode_component(v)?),
            "fp" => {
                let decoded_fp = percent_decode_component(v)?;
                fp = Some(normalize_fingerprint(&decoded_fp)?);
            }
            "key" => key = Some(percent_decode_component(v)?),
            "os" => os = Some(percent_decode_component(v)?),
            "port" => {
                if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(SecurityError::InvalidPairingUri(
                        "invalid port value".to_owned(),
                    ));
                }
                let parsed = v.parse::<u16>().map_err(|_| {
                    SecurityError::InvalidPairingUri("invalid port value".to_owned())
                })?;
                port = Some(parsed);
            }
            "lan" => lan = Some(percent_decode_component(v)?),
            "pub" => pub_ep = Some(percent_decode_component(v)?),
            "ts" => ts = Some(percent_decode_component(v)?),
            "sig" => sig = Some(percent_decode_component(v)?),
            "tag" => tag = Some(percent_decode_component(v)?),
            "mac" => mac = Some(percent_decode_component(v)?),
            "ipk" => ipk = Some(percent_decode_component(v)?),
            "access" => {
                let decoded = percent_decode_component(v)?;
                access = FriendAccess::parse_str(&decoded).ok_or_else(|| {
                    SecurityError::InvalidPairingUri(format!("invalid access mode '{decoded}'"))
                })?;
            }
            _ => {}
        }
    }

    let entry = FriendEntry {
        velox_id: id
            .ok_or_else(|| SecurityError::InvalidPairingUri("missing id".to_owned()))?,
        user_tag: tag,
        name: name.ok_or_else(|| SecurityError::InvalidPairingUri("missing name".to_owned()))?,
        cert_sha256: fp
            .ok_or_else(|| SecurityError::InvalidPairingUri("missing fp".to_owned()))?,
        friend_secret: key
            .ok_or_else(|| SecurityError::InvalidPairingUri("missing key".to_owned()))?,
        access,
        os: os.unwrap_or_else(|| "windows".to_owned()),
        port: port.ok_or_else(|| SecurityError::InvalidPairingUri("missing port".to_owned()))?,
        lan_ip: lan,
        public_endpoint: pub_ep,
        tailscale_ip: ts,
        signaling_server: sig,
        mac_address: mac,
        inbox_pubkey: ipk,
    };
    entry
        .normalized()
        .map_err(SecurityError::InvalidPairingUri)
}

fn format_candidate_endpoint(raw: &str, default_port: u16) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || default_port == 0
        || trimmed.len() > MAX_ENDPOINT_FIELD_BYTES
        || trimmed
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@'))
    {
        return None;
    }
    if let Ok(sock) = trimmed.parse::<SocketAddr>() {
        return (sock.port() != 0).then(|| sock.to_string());
    }
    if let Ok(ip) = trimmed.parse::<Ipv4Addr>() {
        return Some(format!("{ip}:{default_port}"));
    }
    if let Ok(ip) = trimmed.parse::<Ipv6Addr>() {
        return Some(format!("[{ip}]:{default_port}"));
    }
    if let Some((host, port_str)) = trimmed.rsplit_once(':') {
        if !host.is_empty()
            && !host.contains(':')
            && !port_str.is_empty()
            && port_str.bytes().all(|b| b.is_ascii_digit())
            && port_str.parse::<u16>().is_ok_and(|p| p != 0)
        {
            return Some(trimmed.to_owned());
        }
    }
    Some(format!("{trimmed}:{default_port}"))
}

/// Returns ordered, deduplicated `(label, "host:port")` candidates prioritizing direct LAN
/// and public endpoints before Tailscale (`signaling_server` is handled separately for hole-punch).
pub fn ordered_connect_candidates(entry: &FriendEntry) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let sources = [
        ("LAN", entry.lan_ip.as_deref()),
        ("Pubblico", entry.public_endpoint.as_deref()),
        ("Tailscale", entry.tailscale_ip.as_deref()),
    ];

    for (label, maybe_raw) in sources {
        let Some(raw) = maybe_raw else {
            continue;
        };
        let Some(formatted) = format_candidate_endpoint(raw, entry.port) else {
            continue;
        };
        if seen.insert(formatted.to_ascii_lowercase()) {
            out.push((label.to_owned(), formatted));
        }
    }
    out
}

fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

fn percent_decode_component(input: &str) -> Result<String, SecurityError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(SecurityError::InvalidPairingUri(
                    "truncated percent escape".to_owned(),
                ));
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                .map_err(|_| SecurityError::InvalidPairingUri("non-utf8 escape".to_owned()))?;
            let val = u8::from_str_radix(hex, 16)
                .map_err(|_| SecurityError::InvalidPairingUri("invalid hex escape".to_owned()))?;
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out)
        .map_err(|_| SecurityError::InvalidPairingUri("invalid utf-8 in component".to_owned()))
}

fn write_and_sync_secret_tmp(tmp_path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;

    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let mut file = opts.open(tmp_path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(tmp_path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn write_secret_file_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let pid = std::process::id();
    let tmp_name = match path.file_name().and_then(|n| n.to_str()) {
        Some(name) => format!("{name}.{pid}.tmp"),
        None => format!("velox_friends.{pid}.tmp"),
    };
    let tmp_path = path.with_file_name(tmp_name);

    if let Err(err) = write_and_sync_secret_tmp(&tmp_path, bytes) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

// --- Zero-dependency safe JSON serializer & RFC 8259 parser ---

fn push_json_escaped(out: &mut String, input: &str) {
    out.push('"');
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn push_json_opt_str_field(out: &mut String, key: &str, value: Option<&str>, comma: bool) {
    out.push_str("      ");
    push_json_escaped(out, key);
    out.push_str(": ");
    match value {
        Some(v) => push_json_escaped(out, v),
        None => out.push_str("null"),
    }
    if comma {
        out.push(',');
    }
    out.push('\n');
}

fn serialize_friends_store_json(store: &FriendsStore) -> String {
    let mut out = String::from("{\n  \"version\": 1,\n  \"entries\": [\n");
    for (idx, entry) in store.entries.iter().enumerate() {
        out.push_str("    {\n");
        push_json_opt_str_field(&mut out, "velox_id", Some(&entry.velox_id), true);
        push_json_opt_str_field(&mut out, "name", Some(&entry.name), true);
        push_json_opt_str_field(&mut out, "cert_sha256", Some(&entry.cert_sha256), true);
        push_json_opt_str_field(&mut out, "friend_secret", Some(&entry.friend_secret), true);
        push_json_opt_str_field(&mut out, "access", Some(entry.access.as_str()), true);
        push_json_opt_str_field(&mut out, "os", Some(&entry.os), true);
        let _ = writeln!(&mut out, "      \"port\": {},", entry.port);
        push_json_opt_str_field(&mut out, "lan_ip", entry.lan_ip.as_deref(), true);
        push_json_opt_str_field(
            &mut out,
            "public_endpoint",
            entry.public_endpoint.as_deref(),
            true,
        );
        push_json_opt_str_field(&mut out, "tailscale_ip", entry.tailscale_ip.as_deref(), true);
        push_json_opt_str_field(
            &mut out,
            "signaling_server",
            entry.signaling_server.as_deref(),
            true,
        );
        push_json_opt_str_field(&mut out, "user_tag", entry.user_tag.as_deref(), true);
        push_json_opt_str_field(&mut out, "mac_address", entry.mac_address.as_deref(), true);
        push_json_opt_str_field(&mut out, "inbox_pubkey", entry.inbox_pubkey.as_deref(), false);
        out.push_str("    }");
        if idx + 1 < store.entries.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  ]\n}\n");
    out
}

enum JsonValue {
    Null,
    Bool,
    Int(i64),
    Str(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

struct JsonParser<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            input,
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            if matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, String> {
        if depth > MAX_JSON_DEPTH {
            return Err("JSON nesting depth exceeded".to_owned());
        }
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(depth + 1),
            Some(b'[') => self.parse_array(depth + 1),
            Some(b'"') => self.parse_string().map(JsonValue::Str),
            Some(b't') => self.expect_literal(b"true", JsonValue::Bool),
            Some(b'f') => self.expect_literal(b"false", JsonValue::Bool),
            Some(b'n') => self.expect_literal(b"null", JsonValue::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            Some(other) => Err(format!("unexpected JSON token byte 0x{other:02x}")),
            None => Err("unexpected end of JSON input".to_owned()),
        }
    }

    fn expect_literal(&mut self, lit: &[u8], val: JsonValue) -> Result<JsonValue, String> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err("invalid JSON literal".to_owned())
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.pos += 1; // '{'
        let mut fields = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(fields));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err("expected string key in JSON object".to_owned());
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err("expected ':' after JSON object key".to_owned());
            }
            self.pos += 1;
            let val = self.parse_value(depth)?;
            fields.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(fields));
                }
                _ => return Err("expected ',' or '}' in JSON object".to_owned()),
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            let val = self.parse_value(depth)?;
            items.push(val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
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
        let val =
            u16::from_str_radix(s, 16).map_err(|_| "invalid hex in \\uXXXX escape".to_owned())?;
        self.pos += 4;
        Ok(val)
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.pos += 1; // '"'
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
                                return Err("unpaired high surrogate in JSON string".to_owned());
                            }
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err("invalid low surrogate in JSON string".to_owned());
                            }
                            let cp = 0x10000
                                + ((u32::from(code) - 0xD800) << 10)
                                + (u32::from(low) - 0xDC00);
                            let ch = char::from_u32(cp)
                                .ok_or_else(|| "invalid Unicode scalar value".to_owned())?;
                            out.push(ch);
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            return Err("unpaired low surrogate in JSON string".to_owned());
                        } else {
                            let ch = char::from_u32(u32::from(code))
                                .ok_or_else(|| "invalid Unicode code point".to_owned())?;
                            out.push(ch);
                        }
                    }
                    _ => return Err("unsupported JSON escape sequence".to_owned()),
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
                    .ok_or_else(|| "unexpected EOF in JSON string".to_owned())?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("unterminated JSON string".to_owned())
    }

    fn parse_number(&mut self) -> Result<JsonValue, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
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
        if is_float {
            let f = raw
                .parse::<f64>()
                .map_err(|_| "invalid JSON float".to_owned())?;
            Ok(JsonValue::Int(f as i64))
        } else {
            let n = raw
                .parse::<i64>()
                .map_err(|_| "JSON integer out of range".to_owned())?;
            Ok(JsonValue::Int(n))
        }
    }
}

fn json_entry_from_object(fields: Vec<(String, JsonValue)>) -> Result<FriendEntry, String> {
    let mut velox_id = None;
    let mut user_tag = None;
    let mut name = None;
    let mut cert_sha256 = None;
    let mut friend_secret = None;
    let mut access = FriendAccess::AskApproval;
    let mut os = None;
    let mut port = None;
    let mut lan_ip = None;
    let mut public_endpoint = None;
    let mut tailscale_ip = None;
    let mut signaling_server = None;
    let mut mac_address = None;
    let mut inbox_pubkey = None;

    for (k, v) in fields {
        match (k.as_str(), v) {
            ("velox_id", JsonValue::Str(s)) => velox_id = Some(s),
            ("name", JsonValue::Str(s)) => name = Some(s),
            ("cert_sha256", JsonValue::Str(s)) => cert_sha256 = Some(s),
            ("friend_secret", JsonValue::Str(s)) => friend_secret = Some(s),
            ("access", JsonValue::Str(s)) => {
                access = FriendAccess::parse_str(&s)
                    .ok_or_else(|| format!("invalid access value '{s}'"))?;
            }
            ("os", JsonValue::Str(s)) => os = Some(s),
            ("port", JsonValue::Int(n)) => {
                port = u16::try_from(n).ok();
            }
            ("lan_ip", JsonValue::Str(s)) => lan_ip = Some(s),
            ("lan_ip", JsonValue::Null) => lan_ip = None,
            ("public_endpoint", JsonValue::Str(s)) => public_endpoint = Some(s),
            ("public_endpoint", JsonValue::Null) => public_endpoint = None,
            ("tailscale_ip", JsonValue::Str(s)) => tailscale_ip = Some(s),
            ("tailscale_ip", JsonValue::Null) => tailscale_ip = None,
            ("signaling_server", JsonValue::Str(s)) => signaling_server = Some(s),
            ("signaling_server", JsonValue::Null) => signaling_server = None,
            ("user_tag", JsonValue::Str(s)) => user_tag = Some(s),
            ("user_tag", JsonValue::Null) => user_tag = None,
            ("mac_address", JsonValue::Str(s)) => mac_address = Some(s),
            ("mac_address", JsonValue::Null) => mac_address = None,
            ("inbox_pubkey", JsonValue::Str(s)) => inbox_pubkey = Some(s),
            ("inbox_pubkey", JsonValue::Null) => inbox_pubkey = None,
            (
                _,
                JsonValue::Null
                | JsonValue::Bool
                | JsonValue::Int(_)
                | JsonValue::Str(_)
                | JsonValue::Array(_)
                | JsonValue::Object(_),
            ) => {}
        }
    }

    let entry = FriendEntry {
        velox_id: velox_id.ok_or_else(|| "missing velox_id".to_owned())?,
        user_tag,
        name: name.ok_or_else(|| "missing name".to_owned())?,
        cert_sha256: cert_sha256.ok_or_else(|| "missing cert_sha256".to_owned())?,
        friend_secret: friend_secret.ok_or_else(|| "missing friend_secret".to_owned())?,
        access,
        os: os.unwrap_or_else(|| "windows".to_owned()),
        port: port.ok_or_else(|| "missing or invalid port".to_owned())?,
        lan_ip,
        public_endpoint,
        tailscale_ip,
        signaling_server,
        mac_address,
        inbox_pubkey,
    };
    entry.normalized()
}

fn parse_friends_store_json(text: &str) -> Result<FriendsStore, String> {
    let mut parser = JsonParser::new(text);
    let root = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err("trailing characters after JSON document".to_owned());
    }

    let items = match root {
        JsonValue::Object(fields) => {
            let mut found = None;
            for (k, v) in fields {
                if k == "entries" {
                    if let JsonValue::Array(arr) = v {
                        found = Some(arr);
                    } else {
                        return Err("'entries' field must be a JSON array".to_owned());
                    }
                }
            }
            found.ok_or_else(|| "missing 'entries' array in friends store".to_owned())?
        }
        JsonValue::Array(arr) => arr,
        _ => return Err("friends store root must be a JSON object or array".to_owned()),
    };

    let mut store = FriendsStore::default();
    for item in items {
        let JsonValue::Object(fields) = item else {
            continue;
        };
        if let Ok(entry) = json_entry_from_object(fields) {
            let _ = store.upsert(entry);
        }
    }
    Ok(store)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry() -> FriendEntry {
        let fp = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90".to_owned();
        FriendEntry {
            velox_id: derive_velox_id(&fp),
            user_tag: Some("Alice#12345".to_owned()),
            name: "PC Casa & Studio (RTX 3090) 🚀".to_owned(),
            cert_sha256: fp,
            friend_secret: generate_friend_secret().expect("secret"),
            access: FriendAccess::AskApproval,
            os: "windows".to_owned(),
            port: 47984,
            lan_ip: Some("192.168.1.50".to_owned()),
            public_endpoint: Some("203.0.113.10:51234".to_owned()),
            tailscale_ip: Some("100.64.10.20".to_owned()),
            signaling_server: Some("sig.velox.example:47985".to_owned()),
            mac_address: Some("02:1A:2B:3C:4D:5E".to_owned()),
            inbox_pubkey: Some("hSDwCYkwp1R0i33ctD73Wg2/Og0mOBr066SpjqqbTmo=".to_owned()),
        }
    }

    #[test]
    fn derive_velox_id_is_deterministic_and_handles_colons() {
        let raw = "a1b2c3d4".to_owned() + &"0".repeat(56);
        assert_eq!(derive_velox_id(&raw), "VLX-A1B2-C3D4");

        let colon = format!("a1:b2:c3:d4:{}", vec!["00"; 28].join(":"));
        assert_eq!(derive_velox_id(&colon), "VLX-A1B2-C3D4");

        let secret = generate_friend_secret().expect("friend secret");
        assert_eq!(secret.len(), 19);
        assert_eq!(secret.as_bytes()[4], b'-');
        assert_eq!(secret.as_bytes()[9], b'-');
        assert_eq!(secret.as_bytes()[14], b'-');
    }

    #[test]
    fn friend_code_roundtrip_handles_special_chars_and_optional_fields() {
        let entry = sample_entry();
        let uri = encode_friend_code(&entry).expect("encode friend code");
        assert!(uri.starts_with("velox://friend?id=VLX-A1B2-C3D4"));
        assert!(uri.contains("&lan=192.168.1.50"));
        assert!(uri.contains("&pub=203.0.113.10%3A51234"));
        assert!(uri.contains("&ts=100.64.10.20"));
        assert!(uri.contains("&sig=sig.velox.example%3A47985"));

        let decoded = decode_friend_code(&uri).expect("decode friend code");
        assert_eq!(decoded, entry);

        // Optional fields omitted when None, non-default access preserved.
        let minimal = FriendEntry {
            user_tag: None,
            access: FriendAccess::ViewOnly,
            lan_ip: None,
            public_endpoint: None,
            tailscale_ip: None,
            signaling_server: None,
            mac_address: None,
            inbox_pubkey: None,
            ..entry
        };
        let min_uri = encode_friend_code(&minimal).expect("encode minimal");
        assert!(!min_uri.contains("&lan="));
        assert!(!min_uri.contains("&pub="));
        assert!(!min_uri.contains("&ts="));
        assert!(!min_uri.contains("&sig="));
        assert!(!min_uri.contains("&tag="));
        let min_decoded = decode_friend_code(&min_uri).expect("decode minimal");
        assert_eq!(min_decoded, minimal);

        // Rejects bad prefix, oversized URI, duplicate keys, control chars.
        assert!(decode_friend_code("https://example.com").is_err());
        assert!(decode_friend_code(&format!(
            "velox://friend?id=VLX-1111-2222&name={}&fp={}&key=AAAA-BBBB&os=windows&port=47984",
            "A".repeat(MAX_FRIEND_CODE_BYTES),
            "a".repeat(64)
        ))
        .is_err());
        assert!(decode_friend_code(&format!("{uri}&id=VLX-9999-8888")).is_err());
        assert!(decode_friend_code(&format!("{uri}\n")).is_err());
    }

    #[test]
    fn friends_store_persistence_upsert_remove_and_constant_time_secret_lookup() {
        let mut dir = std::env::temp_dir();
        let mut nonce = [0u8; 8];
        getrandom::getrandom(&mut nonce).expect("rng");
        dir.push(format!("velox_friends_test_{:x}", u64::from_le_bytes(nonce)));
        let path = dir.join("friends.json");

        // Missing file loads cleanly as empty store.
        assert!(FriendsStore::load(&path).entries.is_empty());

        let mut store = FriendsStore::default();
        let mut e1 = sample_entry();
        let mut e2 = sample_entry();
        e2.cert_sha256 = "f0e1d2c3".to_owned() + &"b".repeat(56);
        e2.velox_id = derive_velox_id(&e2.cert_sha256);
        e2.user_tag = Some("LaptopUser#77889".to_owned());
        e2.name = "Laptop \"Lavoro\" \\ Test".to_owned();
        e2.friend_secret = generate_friend_secret().expect("secret 2");
        e2.access = FriendAccess::Unattended;

        store.upsert(e1.clone()).expect("upsert e1");
        store.upsert(e2.clone()).expect("upsert e2");
        assert_eq!(store.entries.len(), 2);

        // Deduplicate on velox_id.
        e1.name = "PC Casa Aggiornato".to_owned();
        store.upsert(e1.clone()).expect("update e1");
        assert_eq!(store.entries.len(), 2);
        assert_eq!(
            store.find_by_id(&e1.velox_id).map(|e| e.name.as_str()),
            Some("PC Casa Aggiornato")
        );

        // Constant-time lookup by secret.
        assert_eq!(
            store
                .find_by_secret(&e2.friend_secret)
                .map(|e| e.velox_id.as_str()),
            Some(e2.velox_id.as_str())
        );
        assert!(store.find_by_secret("WRONG-SECRET").is_none());

        // Atomic save + reload roundtrip.
        store.save(&path).expect("save friends store");
        let reloaded = FriendsStore::load(&path);
        assert_eq!(reloaded, store);

        // Remove entry.
        assert!(store.remove(&e1.velox_id));
        assert!(!store.remove(&e1.velox_id));
        assert_eq!(store.entries.len(), 1);

        // Corrupt JSON recovers cleanly as empty store.
        std::fs::write(&path, b"{not valid json!!!").expect("write corrupt");
        assert!(FriendsStore::load(&path).entries.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ordered_connect_candidates_prioritizes_lan_then_public_then_tailscale() {
        let mut entry = sample_entry();
        let candidates = ordered_connect_candidates(&entry);
        assert_eq!(
            candidates,
            vec![
                ("LAN".to_owned(), "192.168.1.50:47984".to_owned()),
                ("Pubblico".to_owned(), "203.0.113.10:51234".to_owned()),
                ("Tailscale".to_owned(), "100.64.10.20:47984".to_owned()),
            ]
        );

        // Deduplicates matching endpoints while preserving highest-priority label.
        entry.public_endpoint = Some("192.168.1.50:47984".to_owned());
        entry.tailscale_ip = None;
        let deduped = ordered_connect_candidates(&entry);
        assert_eq!(
            deduped,
            vec![("LAN".to_owned(), "192.168.1.50:47984".to_owned())]
        );
    }

    #[test]
    fn user_tag_validation_sanitization_and_security_code() {
        assert_eq!(sanitize_username("  __Alice_PC!  "), "Alice_PC");
        assert_eq!(sanitize_username("---ab"), "VeloxUser");
        assert_eq!(sanitize_username(""), "VeloxUser");
        assert_eq!(
            sanitize_username("ABCDEFGHIJKLMNOPQRSTUVWXYZ123456"),
            "ABCDEFGHIJKLMNOPQRSTUVWX"
        );

        assert_eq!(validate_username("Alice_01").as_deref(), Ok("Alice_01"));
        assert_eq!(validate_username("  Alice-9  ").as_deref(), Ok("Alice-9"));
        assert!(validate_username("ab").is_err());
        assert!(validate_username("_abc").is_err());
        assert!(validate_username("-abc").is_err());
        assert!(validate_username("abc def").is_err());
        assert!(validate_username("abc\n").is_err());
        assert!(validate_username(&"a".repeat(25)).is_err());

        assert_eq!(
            parse_user_tag("Alice#12345"),
            Some(("Alice".to_owned(), "12345".to_owned()))
        );
        assert_eq!(
            parse_user_tag("  Alice_1#00007  "),
            Some(("Alice_1".to_owned(), "00007".to_owned()))
        );
        assert_eq!(format_user_tag("Alice", "12345"), "Alice#12345");

        for bad in [
            "Alice#1234",
            "Alice#123456",
            "Alice#12a45",
            "Alice #12345",
            "Alice#12345#1",
            "ab#12345",
            "_abc#12345",
            "Alice\n#12345",
            "Alice",
        ] {
            assert_eq!(parse_user_tag(bad), None, "expected None for {bad:?}");
        }

        let fp = "a3f98b2c".to_owned() + &"0".repeat(56);
        assert_eq!(derive_security_check_code(&fp), "A3F9-8B2C");
    }

    #[test]
    fn generate_unique_discriminator_is_bijective_and_respects_avoids() {
        let fp = "a1b2c3d4".to_owned() + &"e".repeat(56);
        let code = generate_unique_discriminator(
            &fp,
            "Alice",
            &["alice#12345".to_owned()],
            &["54321".to_owned()],
        );
        assert_eq!(code.len(), USER_TAG_DIGITS);
        assert!(code.bytes().all(|b| b.is_ascii_digit()));
        assert_ne!(code, "12345");
        assert_ne!(code, "54321");

        // Block 99,999 codes out of 100,000: full-period permutation MUST find the sole survivor.
        let survivor = 73_917u32;
        let blocked_codes: Vec<String> = (0..100_000u32)
            .filter(|&v| v != survivor)
            .map(|v| format!("{v:05}"))
            .collect();
        let found = generate_unique_discriminator(&fp, "Alice", &[], &blocked_codes);
        assert_eq!(found, format!("{survivor:05}"));
    }

    #[test]
    fn friends_store_legacy_json_compat_find_by_tag_and_tag_dedup() {
        let fp = "a1b2c3d4".to_owned() + &"1".repeat(56);
        let legacy_json = format!(
            r#"{{
              "version": 1,
              "entries": [
                {{
                  "velox_id": "VLX-A1B2-C3D4",
                  "name": "Legacy PC",
                  "cert_sha256": "{fp}",
                  "friend_secret": "AAAA-BBBB-CCCC-DDDD",
                  "access": "ask_approval",
                  "os": "windows",
                  "port": 47984,
                  "lan_ip": "192.168.1.50",
                  "public_endpoint": null,
                  "tailscale_ip": null,
                  "signaling_server": null
                }}
              ]
            }}"#
        );
        let mut store = parse_friends_store_json(&legacy_json).expect("parse legacy json");
        assert_eq!(store.entries.len(), 1);
        assert_eq!(store.entries[0].user_tag, None);
        assert_eq!(store.entries[0].mac_address, None);
        assert_eq!(store.entries[0].inbox_pubkey, None);

        // Upsert entry with user_tag and verify case-insensitive lookup.
        let mut tagged = sample_entry();
        tagged.user_tag = Some("Alice#12345".to_owned());
        tagged.access = FriendAccess::AskApproval;
        store.upsert(tagged.clone()).expect("upsert tagged");
        assert_eq!(
            store.find_by_tag("alice#12345").map(|e| e.velox_id.as_str()),
            Some(tagged.velox_id.as_str())
        );

        // Upgrading a different velox_id with the same user_tag to Unattended deduplicates lower-priv entry.
        let mut upgraded = tagged;
        upgraded.cert_sha256 = "f0f0f0f0".to_owned() + &"2".repeat(56);
        upgraded.velox_id = derive_velox_id(&upgraded.cert_sha256);
        upgraded.name = "Renamed Device".to_owned();
        upgraded.access = FriendAccess::Unattended;
        store.upsert(upgraded.clone()).expect("upsert upgraded");
        assert_eq!(
            store.find_by_tag("ALICE#12345").map(|e| e.velox_id.as_str()),
            Some(upgraded.velox_id.as_str())
        );
        assert_eq!(
            store
                .entries
                .iter()
                .filter(|e| e
                    .user_tag
                    .as_deref()
                    .is_some_and(|t| t.eq_ignore_ascii_case("Alice#12345")))
                .count(),
            1
        );
    }

    #[test]
    fn mac_address_is_normalized_sanitized_and_preserved_across_upserts() {
        let mut store = FriendsStore::default();
        let mut entry = sample_entry();
        entry.mac_address = Some("02-1a-2b-3c-4d-5e".to_owned());
        store.upsert(entry.clone()).expect("upsert with dash mac");
        assert_eq!(
            store
                .find_by_id(&entry.velox_id)
                .and_then(|e| e.mac_address.as_deref()),
            Some("02:1A:2B:3C:4D:5E")
        );

        // Subsequent upsert with None preserves existing MAC.
        let mut without_mac = entry.clone();
        without_mac.name = "Updated Name".to_owned();
        without_mac.mac_address = None;
        store.upsert(without_mac).expect("upsert without mac");
        assert_eq!(
            store
                .find_by_id(&entry.velox_id)
                .and_then(|e| e.mac_address.as_deref()),
            Some("02:1A:2B:3C:4D:5E")
        );

        // Subsequent upsert with invalid/multicast MAC sanitizes to None and preserves existing valid MAC.
        let mut bad_mac = entry.clone();
        bad_mac.mac_address = Some("FF:FF:FF:FF:FF:FF".to_owned());
        store.upsert(bad_mac).expect("upsert with invalid mac sanitized");
        assert_eq!(
            store
                .find_by_id(&entry.velox_id)
                .and_then(|e| e.mac_address.as_deref()),
            Some("02:1A:2B:3C:4D:5E")
        );

        // Subsequent upsert with a new valid unicast MAC updates it cleanly.
        let mut new_mac = entry.clone();
        new_mac.mac_address = Some("d8-bb-c1-aa-bb-cc".to_owned());
        store.upsert(new_mac).expect("upsert with new valid mac");
        assert_eq!(
            store
                .find_by_id(&entry.velox_id)
                .and_then(|e| e.mac_address.as_deref()),
            Some("D8:BB:C1:AA:BB:CC")
        );

        // Direct validate rejects raw unnormalized/invalid MAC.
        let mut raw_bad = entry.clone();
        raw_bad.mac_address = Some("01:00:5E:00:00:01".to_owned());
        assert!(raw_bad.validate().is_err());

        // JSON persistence preserves mac_address and inbox_pubkey cleanly.
        let json = serialize_friends_store_json(&store);
        assert!(json.contains("\"mac_address\": \"D8:BB:C1:AA:BB:CC\""));
        assert!(json.contains("\"inbox_pubkey\": \"hSDwCYkwp1R0i33ctD73Wg2/Og0mOBr066SpjqqbTmo=\""));
        let reparsed = parse_friends_store_json(&json).expect("reparse json");
        assert_eq!(reparsed, store);

        // inbox_pubkey preservation across upsert(None) and invalid key rejection.
        let mut no_ipk = entry.clone();
        no_ipk.inbox_pubkey = None;
        store.upsert(no_ipk).expect("upsert without inbox_pubkey");
        assert_eq!(
            store
                .find_by_id(&entry.velox_id)
                .and_then(|e| e.inbox_pubkey.as_deref()),
            entry.inbox_pubkey.as_deref()
        );
        let mut bad_ipk = entry;
        bad_ipk.inbox_pubkey = Some("not-a-32-byte-key".to_owned());
        assert!(store.upsert(bad_ipk).is_err());
    }
}
