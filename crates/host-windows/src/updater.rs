use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use sha2::{Digest, Sha256};

use crate::discovery::is_tailscale_or_loopback_source;

/// Current Velox application semantic version advertised across discovery, UI, and updates.
pub const APP_VERSION: &str = "0.26.1";

/// Tagged release version string corresponding to `APP_VERSION`.
pub const APP_VERSION_TAG: &str = "v0.26.1";

/// Default Android `versionCode` paired with `APP_VERSION` (`0.26.1` -> `36`).
pub const DEFAULT_ANDROID_VERSION_CODE: u32 = 36;

/// TCP port for the built-in Tailscale-only peer-to-peer update HTTP server.
pub const UPDATE_HTTP_PORT: u16 = 47987;

/// Global zero-token Cloud release metadata endpoint (HTTPS, no GitHub token required).
#[cfg(windows)]
const CLOUD_LATEST_RELEASE_URL: &str = "https://velox-signaling.vercel.app/api/v1/latest-release";
/// Strictly allowed official GitHub Releases download prefix for Cloud-advertised Windows binaries.
#[cfg(any(windows, test))]
const ALLOWED_CLOUD_WINDOWS_DOWNLOAD_PREFIX: &str =
    "https://github.com/cosminministeri/velox/releases/download/";

#[cfg(windows)]
const GITHUB_API_HOST: &str = "api.github.com";
#[cfg(windows)]
const GITHUB_LATEST_API_PATH: &str = "/repos/cosminministeri/velox/releases/latest";
const USER_AGENT: &str = "Velox-Updater/0.26.1";

const MAX_MANIFEST_BYTES: usize = 256 * 1024;
const MAX_STATIC_MANIFEST_BYTES: u64 = 64 * 1024;
const MAX_ANDROID_META_BYTES: u64 = 16 * 1024;
const ANDROID_META_FILENAME: &str = "android_meta.json";
const MAX_UPDATE_EXE_BYTES: u64 = 64 * 1024 * 1024;
const MIN_UPDATE_EXE_BYTES: u64 = 512 * 1024;
const MAX_HTTP_REQUEST_BYTES: usize = 4 * 1024;
const MAX_HTTP_RESPONSE_HEADER_BYTES: usize = 16 * 1024;
const MAX_CONCURRENT_SERVE_HANDLERS: usize = 4;
const MAX_JSON_DEPTH: usize = 32;
#[cfg(windows)]
const MAX_REDIRECTS: usize = 5;

const PEER_CONNECT_TIMEOUT: Duration = Duration::from_millis(2000);
const MAX_PARALLEL_PEER_PROBES: usize = 6;
const PEER_IO_TIMEOUT: Duration = Duration::from_secs(5);
const DOWNLOAD_IO_TIMEOUT: Duration = Duration::from_secs(30);
const SERVER_ACCEPT_POLL: Duration = Duration::from_millis(100);
const STAGED_EXE_FILENAME: &str = "Velox-staged.exe";
const STAGED_INSTALLER_FILENAME: &str = "Velox-Setup-update.exe";
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Metadata describing an available Velox Windows update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableUpdate {
    pub version: String,
    pub download_url: String,
    pub sha256: Option<String>,
    pub size: Option<u64>,
    pub source_label: String,
    pub use_github_auth: bool,
    pub is_installer: bool,
}

/// Handle for the background peer-to-peer HTTP update server thread.
pub struct UpdateServerHandle {
    #[cfg(test)]
    local_addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl UpdateServerHandle {
    #[cfg(test)]
    fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Signals the update server to stop and joins its background listener thread.
    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for UpdateServerHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// Parses a semantic version string into `(major, minor, patch)`.
///
/// Accepts optional leading `v`/`V`, two-component (`"0.4"` -> `(0, 4, 0)`) or three-component
/// (`"v0.4.1"`) versions, and strips prerelease/build suffixes (`"0.4.1-beta"`, `"0.4.1+123"`).
pub fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let trimmed = raw.trim();
    let without_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let core = without_v.split(['-', '+']).next().unwrap_or("");
    if core.is_empty() {
        return None;
    }

    let mut parts = core.split('.');
    let major = parse_ascii_u32(parts.next()?)?;
    let minor = parse_ascii_u32(parts.next()?)?;
    let patch = match parts.next() {
        Some(p) => parse_ascii_u32(p)?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn parse_ascii_u32(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u32>().ok()
}

/// Returns `true` iff both versions parse as semver and `candidate` is strictly newer than `current`.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

/// Returns `true` iff `candidate` is a Major version upgrade relative to `current`
/// (e.g. `0.13.0` -> `1.0.0`, or `1.4.2` -> `2.0.0`).
pub fn is_major_update(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some((cur_maj, _, _)), Some((cand_maj, _, _))) => cand_maj > cur_maj,
        _ => false,
    }
}

/// Returns `true` if a valid non-empty `github.token` is currently saved in `config_dir`.
pub fn has_github_token(config_dir: &Path) -> bool {
    read_optional_github_token(config_dir).is_some()
}

/// Atomically saves (or removes when empty) an optional GitHub Personal Access Token in
/// `<config_dir>/github.token` locked strictly to `SYSTEM + Administrators`.
pub fn save_github_token(config_dir: &Path, raw: Option<&str>) -> Result<bool, String> {
    let token_path = config_dir.join("github.token");
    let trimmed = raw.unwrap_or("").trim();
    if trimmed.is_empty() {
        match fs::remove_file(&token_path) {
            Ok(()) => return Ok(false),
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
            Err(err) => {
                return Err(crate::i18n::pick(
                    format!("impossibile rimuovere github.token: {err}"),
                    format!("unable to remove github.token: {err}"),
                ))
            }
        }
    }
    if trimmed.len() > 256
        || trimmed
            .bytes()
            .any(|b| matches!(b, b'\r' | b'\n' | b'\0' | b' ' | b'\t') || b < 0x20 || b == 0x7F)
    {
        return Err(
            crate::i18n::tr("Token GitHub non valido (spazi o caratteri di controllo).").to_owned(),
        );
    }
    fs::create_dir_all(config_dir).map_err(|e| {
        crate::i18n::pick(
            format!("impossibile creare directory config: {e}"),
            format!("unable to create config directory: {e}"),
        )
    })?;
    let tmp_path = config_dir.join(format!("github.token.tmp.{}", std::process::id()));
    fs::write(&tmp_path, format!("{trimmed}\n")).map_err(|e| {
        crate::i18n::pick(
            format!("impossibile scrivere github.token: {e}"),
            format!("unable to write github.token: {e}"),
        )
    })?;
    let _ = crate::service::restrict_file_to_system_and_admins(&tmp_path);
    if let Err(err) = fs::rename(&tmp_path, &token_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(crate::i18n::pick(
            format!("impossibile salvare github.token: {err}"),
            format!("unable to save github.token: {err}"),
        ));
    }
    let _ = crate::service::restrict_file_to_system_and_admins(&token_path);
    Ok(true)
}

/// Immediately classifies local / Tailscale IP addresses into human-readable Italian locations
/// with ZERO external network traffic. Returns `None` for public Internet (WAN) IPs.
pub fn resolve_client_location_local(ip: IpAddr) -> Option<String> {
    let canon = match ip {
        IpAddr::V6(v6) => {
            let [s0, s1, s2, s3, s4, s5, s6, s7] = v6.segments();
            if s0 == 0 && s1 == 0 && s2 == 0 && s3 == 0 && s4 == 0 && s5 == 0xFFFF {
                let [a, b] = s6.to_be_bytes();
                let [c, d] = s7.to_be_bytes();
                IpAddr::V4(std::net::Ipv4Addr::new(a, b, c, d))
            } else {
                IpAddr::V6(v6)
            }
        }
        IpAddr::V4(v4) => IpAddr::V4(v4),
    };

    match canon {
        IpAddr::V4(v4) => {
            if v4.is_loopback() {
                return Some(crate::i18n::tr("Questo PC (Localhost)").to_owned());
            }
            let o = v4.octets();
            if o[0] == 100 && (o[1] & 0xC0) == 0x40 {
                return Some(crate::i18n::tr("Rete privata Tailscale").to_owned());
            }
            if v4.is_private() || v4.is_link_local() {
                return Some(crate::i18n::tr("Rete locale (LAN)").to_owned());
            }
            None
        }
        IpAddr::V6(v6) => {
            if v6.is_loopback() {
                return Some(crate::i18n::tr("Questo PC (Localhost)").to_owned());
            }
            let s = v6.segments();
            if s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0 {
                return Some(crate::i18n::tr("Rete privata Tailscale").to_owned());
            }
            if (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80 {
                return Some(crate::i18n::tr("Rete locale (LAN)").to_owned());
            }
            None
        }
    }
}

fn sanitize_location_part(raw: &str, max_len: usize) -> String {
    let mut out = String::new();
    for ch in raw.trim().chars() {
        if ch.is_control() {
            continue;
        }
        if out.len() + ch.len_utf8() > max_len {
            break;
        }
        out.push(ch);
    }
    out
}

/// Resolves a remote client's human-readable location for the controlled-PC session badge.
/// Never sends private/LAN/Tailscale IPs to any external service; queries `https://ipwho.is/<ip>`
/// over TLS only for public routable WAN IPs (best-effort fallback: `"Rete esterna (WAN)"`).
pub fn lookup_client_location(ip: IpAddr) -> String {
    if let Some(local) = resolve_client_location_local(ip) {
        return local;
    }
    #[cfg(windows)]
    {
        let url = format!("https://ipwho.is/{ip}");
        let mut body = Vec::with_capacity(2048);
        if https_get_to_sink(&url, &["Accept: application/json\r\n"], None, 16 * 1024, |c| {
            body.extend_from_slice(c);
            Ok(())
        })
        .is_ok()
        {
            if let Ok(text) = String::from_utf8(body) {
                let city = json_get_string(&text, "city")
                    .map(|s| sanitize_location_part(&s, 40))
                    .filter(|s| !s.is_empty());
                let country = json_get_string(&text, "country")
                    .map(|s| sanitize_location_part(&s, 40))
                    .filter(|s| !s.is_empty());
                let isp = json_get_string(&text, "isp")
                    .or_else(|| json_get_string(&text, "org"))
                    .map(|s| sanitize_location_part(&s, 32))
                    .filter(|s| !s.is_empty());

                let place = match (city, country) {
                    (Some(c), Some(co)) => Some(format!("{c}, {co}")),
                    (None, Some(co)) => Some(co),
                    (Some(c), None) => Some(c),
                    (None, None) => None,
                };
                if let Some(p) = place {
                    return match isp {
                        Some(org) => format!("{p} ({org})"),
                        None => p,
                    };
                }
            }
        }
    }
    crate::i18n::tr("Rete esterna (WAN)").to_owned()
}

fn normalize_sha256_hex(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let hex = trimmed
        .strip_prefix("sha256:")
        .or_else(|| trimmed.strip_prefix("SHA256:"))
        .unwrap_or(trimmed);
    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(hex.to_ascii_lowercase())
    } else {
        None
    }
}

fn encode_hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn escape_json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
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
    out
}

// ---------------------------------------------------------------------------
// Minimal zero-dependency depth-aware JSON extractors
// ---------------------------------------------------------------------------

fn skip_json_ws(bytes: &[u8], pos: &mut usize) {
    while *pos < bytes.len() && matches!(bytes[*pos], b' ' | b'\t' | b'\r' | b'\n') {
        *pos += 1;
    }
}

fn parse_hex4(bytes: &[u8]) -> Option<u16> {
    if bytes.len() < 4 {
        return None;
    }
    let mut val = 0u16;
    for &b in &bytes[..4] {
        let digit = match b {
            b'0'..=b'9' => (b - b'0') as u16,
            b'a'..=b'f' => (b - b'a' + 10) as u16,
            b'A'..=b'F' => (b - b'A' + 10) as u16,
            _ => return None,
        };
        val = (val << 4) | digit;
    }
    Some(val)
}

fn json_unescape_str(inner: &str) -> Option<String> {
    if !inner.contains('\\') {
        return Some(inner.to_owned());
    }
    let bytes = inner.as_bytes();
    let mut out = String::with_capacity(inner.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            let ch = inner[i..].chars().next()?;
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        i += 1;
        if i >= bytes.len() {
            return None;
        }
        match bytes[i] {
            b'"' => {
                out.push('"');
                i += 1;
            }
            b'\\' => {
                out.push('\\');
                i += 1;
            }
            b'/' => {
                out.push('/');
                i += 1;
            }
            b'b' => {
                out.push('\u{0008}');
                i += 1;
            }
            b'f' => {
                out.push('\u{000C}');
                i += 1;
            }
            b'n' => {
                out.push('\n');
                i += 1;
            }
            b'r' => {
                out.push('\r');
                i += 1;
            }
            b't' => {
                out.push('\t');
                i += 1;
            }
            b'u' => {
                i += 1;
                let code = parse_hex4(bytes.get(i..)?)?;
                i += 4;
                if (0xD800..=0xDBFF).contains(&code) {
                    if bytes.get(i..i + 2) != Some(b"\\u") {
                        return None;
                    }
                    i += 2;
                    let low = parse_hex4(bytes.get(i..)?)?;
                    i += 4;
                    if !(0xDC00..=0xDFFF).contains(&low) {
                        return None;
                    }
                    let combined =
                        0x10000 + (((u32::from(code) - 0xD800) << 10) | (u32::from(low) - 0xDC00));
                    out.push(char::from_u32(combined)?);
                } else {
                    out.push(char::from_u32(u32::from(code))?);
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

fn scan_json_string_span(bytes: &[u8], pos: &mut usize) -> Option<(usize, usize)> {
    if bytes.get(*pos) != Some(&b'"') {
        return None;
    }
    *pos += 1;
    let start = *pos;
    while *pos < bytes.len() {
        match bytes[*pos] {
            b'"' => {
                let end = *pos;
                *pos += 1;
                return Some((start, end));
            }
            b'\\' => {
                *pos += 2;
                if *pos > bytes.len() {
                    return None;
                }
            }
            b if b < 0x20 => return None,
            _ => {
                *pos += 1;
            }
        }
    }
    None
}

fn parse_json_string_at(s: &str, pos: &mut usize) -> Option<String> {
    let (start, end) = scan_json_string_span(s.as_bytes(), pos)?;
    json_unescape_str(&s[start..end])
}

fn skip_json_value(bytes: &[u8], pos: &mut usize, depth: usize) -> Option<(usize, usize)> {
    if depth > MAX_JSON_DEPTH {
        return None;
    }
    skip_json_ws(bytes, pos);
    let start = *pos;
    let first = *bytes.get(*pos)?;
    match first {
        b'"' => {
            let _ = scan_json_string_span(bytes, pos)?;
            Some((start, *pos))
        }
        b'{' => {
            *pos += 1;
            skip_json_ws(bytes, pos);
            if bytes.get(*pos) == Some(&b'}') {
                *pos += 1;
                return Some((start, *pos));
            }
            loop {
                skip_json_ws(bytes, pos);
                let _ = scan_json_string_span(bytes, pos)?;
                skip_json_ws(bytes, pos);
                if bytes.get(*pos) != Some(&b':') {
                    return None;
                }
                *pos += 1;
                let _ = skip_json_value(bytes, pos, depth + 1)?;
                skip_json_ws(bytes, pos);
                match bytes.get(*pos) {
                    Some(&b',') => {
                        *pos += 1;
                    }
                    Some(&b'}') => {
                        *pos += 1;
                        return Some((start, *pos));
                    }
                    _ => return None,
                }
            }
        }
        b'[' => {
            *pos += 1;
            skip_json_ws(bytes, pos);
            if bytes.get(*pos) == Some(&b']') {
                *pos += 1;
                return Some((start, *pos));
            }
            loop {
                let _ = skip_json_value(bytes, pos, depth + 1)?;
                skip_json_ws(bytes, pos);
                match bytes.get(*pos) {
                    Some(&b',') => {
                        *pos += 1;
                    }
                    Some(&b']') => {
                        *pos += 1;
                        return Some((start, *pos));
                    }
                    _ => return None,
                }
            }
        }
        b't' => {
            if bytes.get(*pos..*pos + 4) == Some(b"true") {
                *pos += 4;
                Some((start, *pos))
            } else {
                None
            }
        }
        b'f' => {
            if bytes.get(*pos..*pos + 5) == Some(b"false") {
                *pos += 5;
                Some((start, *pos))
            } else {
                None
            }
        }
        b'n' => {
            if bytes.get(*pos..*pos + 4) == Some(b"null") {
                *pos += 4;
                Some((start, *pos))
            } else {
                None
            }
        }
        b'-' | b'0'..=b'9' => {
            *pos += 1;
            while *pos < bytes.len()
                && matches!(
                    bytes[*pos],
                    b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'
                )
            {
                *pos += 1;
            }
            Some((start, *pos))
        }
        _ => None,
    }
}

fn find_json_field<'a>(json: &'a str, target_key: &str) -> Option<&'a str> {
    let bytes = json.as_bytes();
    let mut pos = 0;
    skip_json_ws(bytes, &mut pos);
    if bytes.get(pos) != Some(&b'{') {
        return None;
    }
    pos += 1;
    skip_json_ws(bytes, &mut pos);
    if bytes.get(pos) == Some(&b'}') {
        return None;
    }
    loop {
        skip_json_ws(bytes, &mut pos);
        let key = parse_json_string_at(json, &mut pos)?;
        skip_json_ws(bytes, &mut pos);
        if bytes.get(pos) != Some(&b':') {
            return None;
        }
        pos += 1;
        let (v_start, v_end) = skip_json_value(bytes, &mut pos, 0)?;
        if key == target_key {
            return Some(&json[v_start..v_end]);
        }
        skip_json_ws(bytes, &mut pos);
        match bytes.get(pos) {
            Some(&b',') => {
                pos += 1;
            }
            Some(&b'}') => return None,
            _ => return None,
        }
    }
}

fn json_get_string(json: &str, key: &str) -> Option<String> {
    let raw = find_json_field(json, key)?;
    let mut pos = 0;
    parse_json_string_at(raw, &mut pos)
}

fn json_get_u64(json: &str, key: &str) -> Option<u64> {
    let raw = find_json_field(json, key)?.trim();
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u64>().ok()
}

fn json_get_array_objects<'a>(json: &'a str, key: &str) -> Vec<&'a str> {
    let Some(raw) = find_json_field(json, key) else {
        return Vec::new();
    };
    let bytes = raw.as_bytes();
    let mut pos = 0;
    skip_json_ws(bytes, &mut pos);
    if bytes.get(pos) != Some(&b'[') {
        return Vec::new();
    }
    pos += 1;
    skip_json_ws(bytes, &mut pos);
    if bytes.get(pos) == Some(&b']') {
        return Vec::new();
    }
    let mut out = Vec::new();
    while let Some((v_start, v_end)) = skip_json_value(bytes, &mut pos, 0) {
        let slice = &raw[v_start..v_end];
        if slice.as_bytes().first() == Some(&b'{') {
            out.push(slice);
        }
        skip_json_ws(bytes, &mut pos);
        match bytes.get(pos) {
            Some(&b',') => {
                pos += 1;
            }
            Some(&b']') => break,
            _ => break,
        }
    }
    out
}

// ---------------------------------------------------------------------------
// URL parser (strict, anti-smuggling)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedUrl {
    is_https: bool,
    host: String,
    port: u16,
    path_and_query: String,
}

fn starts_with_https_ignore_ascii_case(s: &str) -> bool {
    s.as_bytes()
        .get(..8)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"https://"))
}

fn starts_with_http_ignore_ascii_case(s: &str) -> bool {
    s.as_bytes()
        .get(..7)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"http://"))
}

fn is_safe_peer_update_path(path: &str) -> bool {
    const PREFIX: &str = "/velox-update/";
    if !path.starts_with(PREFIX) || path.len() <= PREFIX.len() {
        return false;
    }
    if path.contains("..") {
        return false;
    }
    !path.bytes().any(|b| {
        b < 0x20 || b == 0x7F || b.is_ascii_whitespace() || matches!(b, b'?' | b'#' | b'\\')
    })
}

fn parse_url(raw: &str) -> Result<ParsedUrl, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| matches!(b, b'\r' | b'\n' | b'\0' | b' ' | b'\t'))
    {
        return Err("URL non valido".to_owned());
    }

    let (is_https, rest, default_port) = if starts_with_https_ignore_ascii_case(trimmed) {
        (true, &trimmed[8..], 443u16)
    } else if starts_with_http_ignore_ascii_case(trimmed) {
        (false, &trimmed[7..], 80u16)
    } else {
        return Err("schema URL non supportato".to_owned());
    };

    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].to_owned()),
        None => (rest, "/".to_owned()),
    };

    if authority.is_empty() || authority.contains('@') {
        return Err("authority URL non valida".to_owned());
    }

    let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
        let close = after_open
            .find(']')
            .ok_or_else(|| "host IPv6 non valido".to_owned())?;
        let host_part = &after_open[..close];
        let rem = &after_open[close + 1..];
        let port = if rem.is_empty() {
            default_port
        } else if let Some(p_str) = rem.strip_prefix(':') {
            p_str
                .parse::<u16>()
                .ok()
                .filter(|&p| p > 0)
                .ok_or_else(|| "porta URL non valida".to_owned())?
        } else {
            return Err("authority IPv6 malformata".to_owned());
        };
        (host_part.to_owned(), port)
    } else if let Some((h, p_str)) = authority.rsplit_once(':') {
        if h.contains(':') {
            return Err("host IPv6 senza parentesi quadre".to_owned());
        }
        let port = p_str
            .parse::<u16>()
            .ok()
            .filter(|&p| p > 0)
            .ok_or_else(|| "porta URL non valida".to_owned())?;
        (h.to_owned(), port)
    } else {
        (authority.to_owned(), default_port)
    };

    if host.is_empty() {
        return Err("host URL mancante".to_owned());
    }

    Ok(ParsedUrl {
        is_https,
        host,
        port,
        path_and_query,
    })
}

// ---------------------------------------------------------------------------
// A) Local Peer Update HTTP Server (TCP 47987)
// ---------------------------------------------------------------------------

struct CachedFileDigest {
    size: u64,
    modified: Option<SystemTime>,
    sha256: String,
}

type DigestCache = Arc<Mutex<HashMap<PathBuf, CachedFileDigest>>>;

struct ActiveHandlerGuard(Arc<AtomicUsize>);

impl Drop for ActiveHandlerGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn compute_or_get_cached_sha256(cache: &DigestCache, path: &Path) -> std::io::Result<(u64, String)> {
    let meta = fs::metadata(path)?;
    let size = meta.len();
    let modified = meta.modified().ok();

    let cached_hit = modified.and_then(|mtime| {
        let guard = cache.lock().ok()?;
        let entry = guard.get(path)?;
        (entry.size == size && entry.modified == Some(mtime)).then(|| entry.sha256.clone())
    });
    if let Some(sha256) = cached_hit {
        return Ok((size, sha256));
    }

    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut hashed_bytes = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        hashed_bytes = hashed_bytes.saturating_add(n as u64);
    }
    let sha256 = encode_hex_lower(&hasher.finalize());

    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 8 && !guard.contains_key(path) {
            guard.clear();
        }
        guard.insert(
            path.to_path_buf(),
            CachedFileDigest {
                size: hashed_bytes,
                modified,
                sha256: sha256.clone(),
            },
        );
    }

    Ok((hashed_bytes, sha256))
}

/// Starts the built-in Tailscale-only peer-to-peer HTTP update server bound exclusively to
/// `<tailscale_ip>:47987` (NEVER `0.0.0.0:47987`).
///
/// If Tailscale is not active on this host, returns `None` so zero TCP ports are exposed on
/// LAN or Public Wi-Fi.
pub fn start_update_server(
    updates_dir: PathBuf,
    tailscale_ip: Option<&str>,
    shutdown: Arc<AtomicBool>,
) -> Option<UpdateServerHandle> {
    let bind_ip = match tailscale_ip.and_then(|s| s.trim().parse::<std::net::IpAddr>().ok()) {
        Some(ip) if is_tailscale_or_loopback_source(ip) && !ip.is_loopback() => ip,
        _ => {
            tracing::info!(
                "Tailscale interface not active; disabling P2P update HTTP server (TCP 47987) to keep LAN/Public interfaces closed"
            );
            return None;
        }
    };
    start_update_server_inner(
        SocketAddr::new(bind_ip, UPDATE_HTTP_PORT),
        updates_dir,
        shutdown,
        None,
    )
}

fn start_update_server_inner(
    bind_addr: SocketAddr,
    updates_dir: PathBuf,
    shutdown: Arc<AtomicBool>,
    override_current_exe: Option<PathBuf>,
) -> Option<UpdateServerHandle> {
    let listener = match TcpListener::bind(bind_addr) {
        Ok(l) => l,
        Err(err) => {
            tracing::warn!(
                bind_addr = %bind_addr,
                error = %err,
                "Velox peer update HTTP server unavailable; continuing without update server"
            );
            return None;
        }
    };
    if let Err(err) = listener.set_nonblocking(true) {
        tracing::warn!(
            bind_addr = %bind_addr,
            error = %err,
            "failed to set non-blocking mode on update server listener"
        );
        return None;
    }

    let local_addr = listener.local_addr().unwrap_or(bind_addr);
    let shutdown_for_thread = Arc::clone(&shutdown);
    let digest_cache: DigestCache = Arc::new(Mutex::new(HashMap::new()));
    let active_handlers = Arc::new(AtomicUsize::new(0));

    let thread = match std::thread::Builder::new()
        .name("velox-updater-srv".to_owned())
        .spawn(move || {
            tracing::info!(
                bind_addr = %local_addr,
                updates_dir = %updates_dir.display(),
                "Velox peer update HTTP server listening"
            );
            while !shutdown_for_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, peer_addr)) => {
                        // STRICT SECURITY: serve peer updates ONLY to Tailscale CGNAT peers (or loopback in tests).
                        if !is_tailscale_or_loopback_source(peer_addr.ip()) {
                            drop(stream);
                            continue;
                        }
                        let prev = active_handlers.fetch_add(1, Ordering::AcqRel);
                        if prev >= MAX_CONCURRENT_SERVE_HANDLERS {
                            active_handlers.fetch_sub(1, Ordering::AcqRel);
                            drop(stream);
                            continue;
                        }
                        let guard = ActiveHandlerGuard(Arc::clone(&active_handlers));
                        let dir = updates_dir.clone();
                        let cache = Arc::clone(&digest_cache);
                        let exe_override = override_current_exe.clone();
                        let _ = std::thread::Builder::new()
                            .name("velox-upd-conn".to_owned())
                            .spawn(move || {
                                let _guard = guard;
                                handle_update_client(stream, &dir, &cache, exe_override.as_deref());
                            });
                    }
                    Err(err) if err.kind() == ErrorKind::WouldBlock => {
                        std::thread::sleep(SERVER_ACCEPT_POLL);
                    }
                    Err(err) => {
                        tracing::debug!(error = %err, "update server accept error");
                        std::thread::sleep(SERVER_ACCEPT_POLL);
                    }
                }
            }
        }) {
        Ok(handle) => handle,
        Err(err) => {
            tracing::warn!(error = %err, "failed to spawn update server thread");
            return None;
        }
    };

    Some(UpdateServerHandle {
        #[cfg(test)]
        local_addr,
        shutdown,
        thread: Some(thread),
    })
}

fn read_http_request_head_with_timeout(
    stream: &mut TcpStream,
    timeout: Duration,
) -> Option<String> {
    let deadline = Instant::now() + timeout;
    let mut buf = Vec::with_capacity(512);
    let mut tmp = [0u8; 512];
    while buf.len() < MAX_HTTP_REQUEST_BYTES {
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        let remaining = deadline.saturating_duration_since(now);
        let _ = stream.set_read_timeout(Some(remaining));
        let to_read = tmp.len().min(MAX_HTTP_REQUEST_BYTES - buf.len());
        match stream.read(&mut tmp[..to_read]) {
            Ok(0) => return None,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n")
                    || buf.windows(2).any(|w| w == b"\n\n")
                {
                    return String::from_utf8(buf).ok();
                }
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    None
}

fn read_http_request_head(stream: &mut TcpStream) -> Option<String> {
    read_http_request_head_with_timeout(stream, PEER_IO_TIMEOUT)
}

fn write_http_simple_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn stream_file_response(stream: &mut TcpStream, path: &Path, require_non_reparse: bool) {
    if require_non_reparse && !is_safe_non_reparse_file(path) {
        write_http_simple_response(stream, "404 Not Found", "text/plain", b"Not Found");
        return;
    }
    let Ok(file) = File::open(path) else {
        write_http_simple_response(stream, "404 Not Found", "text/plain", b"Not Found");
        return;
    };
    let Ok(meta) = file.metadata() else {
        write_http_simple_response(
            stream,
            "500 Internal Server Error",
            "text/plain",
            b"Metadata Error",
        );
        return;
    };
    if require_non_reparse {
        if !meta.is_file() {
            write_http_simple_response(stream, "404 Not Found", "text/plain", b"Not Found");
            return;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
            if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                write_http_simple_response(stream, "404 Not Found", "text/plain", b"Not Found");
                return;
            }
        }
    }
    let len = meta.len();
    let _ = stream.set_write_timeout(Some(DOWNLOAD_IO_TIMEOUT));
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(header.as_bytes()).is_err() {
        return;
    }
    let mut limited = file.take(len);
    let mut buf = [0u8; 64 * 1024];
    loop {
        match limited.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if stream.write_all(&buf[..n]).is_err() {
                    return;
                }
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return,
        }
    }
    let _ = stream.flush();
}

/// Checks whether `path` refers to a readable regular file, working around Windows cloud/OneDrive
/// and antivirus reparse points where `Path::is_file()` can spuriously return `false`.
pub(crate) fn is_readable_file(path: &Path) -> bool {
    if path.is_file() {
        return true;
    }
    File::open(path)
        .and_then(|f| f.metadata())
        .is_ok_and(|m| !m.is_dir())
}

/// Rejects symlinks and Windows NTFS reparse points / junctions on directories served by the
/// SYSTEM-privileged update HTTP server.
fn is_safe_non_reparse_dir(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return false;
        }
    }
    true
}

/// Rejects symlinks and Windows NTFS reparse points on files served out of `updates_dir`
/// (prevents arbitrary file read escalation via symlink/junction when running as `SYSTEM`).
fn is_safe_non_reparse_file(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return false;
        }
    }
    true
}

fn resolve_windows_serve_binary(
    updates_dir: &Path,
    override_current_exe: Option<&Path>,
) -> Option<(PathBuf, bool)> {
    // Always serve the running executable first (guaranteed 100% identical to `APP_VERSION`),
    // so a stale `updates/Velox.exe` left over from a previous release can NEVER hijack P2P
    // updates and be advertised under the new `APP_VERSION`.
    if let Some(p) = override_current_exe {
        if is_readable_file(p) {
            return Some((p.to_path_buf(), false));
        }
    } else if let Some(p) = std::env::current_exe().ok().filter(|p| is_readable_file(p)) {
        return Some((p, false));
    }
    let staged_in_updates = updates_dir.join("Velox.exe");
    if is_safe_non_reparse_dir(updates_dir) && is_safe_non_reparse_file(&staged_in_updates) {
        return Some((staged_in_updates, true));
    }
    None
}

fn read_static_manifest(updates_dir: &Path) -> Option<Vec<u8>> {
    if !is_safe_non_reparse_dir(updates_dir) {
        return None;
    }
    let path = updates_dir.join("manifest.json");
    if !is_safe_non_reparse_file(&path) {
        return None;
    }
    let meta = fs::symlink_metadata(&path).ok()?;
    if meta.len() == 0 || meta.len() > MAX_STATIC_MANIFEST_BYTES {
        return None;
    }
    let raw = fs::read_to_string(&path).ok()?;
    json_get_string(&raw, "version")?;
    Some(raw.into_bytes())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StagedAndroidMeta {
    version: String,
    version_code: u32,
    sha256: String,
}

fn parse_staged_android_meta(raw: &str) -> Option<StagedAndroidMeta> {
    let version = json_get_string(raw, "version")?.trim().to_owned();
    if parse_semver(&version).is_none()
        || version.len() > 64
        || version.chars().any(char::is_control)
    {
        return None;
    }
    let version_code_u64 = json_get_u64(raw, "version_code")?;
    let version_code = u32::try_from(version_code_u64).ok().filter(|&c| c > 0)?;
    let sha256 = normalize_sha256_hex(&json_get_string(raw, "sha256")?)?;
    Some(StagedAndroidMeta {
        version,
        version_code,
        sha256,
    })
}

fn read_staged_android_meta(updates_dir: &Path) -> Option<StagedAndroidMeta> {
    if !is_safe_non_reparse_dir(updates_dir) {
        return None;
    }
    let path = updates_dir.join(ANDROID_META_FILENAME);
    if !is_safe_non_reparse_file(&path) {
        return None;
    }
    let meta = fs::symlink_metadata(&path).ok()?;
    if meta.len() == 0 || meta.len() > MAX_ANDROID_META_BYTES {
        return None;
    }
    let raw = fs::read_to_string(&path).ok()?;
    parse_staged_android_meta(&raw)
}

/// Atomically writes `android_meta.json` inside `updates_dir` describing the exact semantic
/// version, Android `versionCode`, and SHA-256 of the staged `Velox-Android.apk`.
///
/// The P2P HTTP update server only advertises `Velox-Android.apk` in `/velox-update/manifest.json`
/// when this sidecar exists and its `sha256` matches the actual `.apk` bytes on disk.
pub fn write_staged_android_meta(
    updates_dir: &Path,
    version: &str,
    version_code: u32,
    apk_sha256: &str,
) -> Result<(), String> {
    let clean_version = version.trim();
    if parse_semver(clean_version).is_none()
        || clean_version.len() > 64
        || clean_version.chars().any(char::is_control)
    {
        return Err("versione Android non valida per android_meta.json".to_owned());
    }
    if version_code == 0 {
        return Err("version_code Android deve essere maggiore di zero".to_owned());
    }
    let clean_sha = normalize_sha256_hex(apk_sha256)
        .ok_or_else(|| "SHA-256 APK non valido (attesi 64 caratteri hex)".to_owned())?;

    fs::create_dir_all(updates_dir)
        .map_err(|e| format!("impossibile creare directory updates: {e}"))?;
    if !is_safe_non_reparse_dir(updates_dir) {
        return Err("directory updates non sicura (symlink/reparse point)".to_owned());
    }
    let meta_path = updates_dir.join(ANDROID_META_FILENAME);
    if meta_path.exists() && !is_safe_non_reparse_file(&meta_path) {
        return Err("android_meta.json non sicuro (symlink/reparse point)".to_owned());
    }

    let payload = format!(
        "{{\"version\":\"{}\",\"version_code\":{},\"sha256\":\"{}\"}}\n",
        escape_json_str(clean_version),
        version_code,
        clean_sha,
    );
    let tmp_path = updates_dir.join(format!("{ANDROID_META_FILENAME}.tmp.{}", std::process::id()));
    fs::write(&tmp_path, payload.as_bytes())
        .map_err(|e| format!("impossibile scrivere android_meta.json temporaneo: {e}"))?;
    let _ = crate::service::restrict_file_to_system_and_admins(&tmp_path);
    if let Err(err) = fs::rename(&tmp_path, &meta_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("impossibile salvare android_meta.json: {err}"));
    }
    let _ = crate::service::restrict_file_to_system_and_admins(&meta_path);
    crate::service::allow_authenticated_users_read(&meta_path);
    Ok(())
}

fn build_manifest_response(
    updates_dir: &Path,
    cache: &DigestCache,
    override_current_exe: Option<&Path>,
) -> Option<Vec<u8>> {
    if let Some(static_bytes) = read_static_manifest(updates_dir) {
        return Some(static_bytes);
    }

    let (win_path, _) = resolve_windows_serve_binary(updates_dir, override_current_exe)?;
    let (win_size, win_sha256) = compute_or_get_cached_sha256(cache, &win_path).ok()?;

    let mut json = String::with_capacity(384);
    let _ = write!(
        json,
        "{{\"version\":\"{}\",\"windows_url\":\"/velox-update/Velox.exe\",\"windows_sha256\":\"{}\",\"windows_size\":{}",
        escape_json_str(APP_VERSION),
        win_sha256,
        win_size,
    );

    let apk_path = updates_dir.join("Velox-Android.apk");
    let apk_digest = (is_safe_non_reparse_dir(updates_dir) && is_safe_non_reparse_file(&apk_path))
        .then(|| compute_or_get_cached_sha256(cache, &apk_path).ok())
        .flatten();
    if let Some((apk_size, apk_sha256)) = apk_digest {
        if let Some(meta) = read_staged_android_meta(updates_dir) {
            if meta.sha256.eq_ignore_ascii_case(&apk_sha256) {
                let _ = write!(
                    json,
                    ",\"android_version\":\"{}\",\"android_version_code\":{},\"android_url\":\"/velox-update/Velox-Android.apk\",\"android_sha256\":\"{}\",\"android_size\":{}",
                    escape_json_str(&meta.version),
                    meta.version_code,
                    apk_sha256,
                    apk_size,
                );
            } else {
                tracing::warn!(
                    expected_sha256 = %meta.sha256,
                    actual_sha256 = %apk_sha256,
                    "omitting Velox-Android.apk from P2P manifest: android_meta.json SHA-256 mismatch"
                );
            }
        } else {
            tracing::debug!(
                "omitting Velox-Android.apk from P2P manifest: missing or invalid android_meta.json"
            );
        }
    }

    json.push('}');
    Some(json.into_bytes())
}

fn handle_update_client(
    mut stream: TcpStream,
    updates_dir: &Path,
    cache: &DigestCache,
    override_current_exe: Option<&Path>,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(PEER_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(PEER_IO_TIMEOUT));

    let Some(req_text) = read_http_request_head(&mut stream) else {
        let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
        write_http_simple_response(&mut stream, "400 Bad Request", "text/plain", b"Bad Request");
        return;
    };
    let first_line = req_text.lines().next().unwrap_or("").trim();
    let mut parts = first_line.split(' ');
    let Some(method) = parts.next() else {
        write_http_simple_response(&mut stream, "400 Bad Request", "text/plain", b"Bad Request");
        return;
    };
    let Some(path) = parts.next() else {
        write_http_simple_response(&mut stream, "400 Bad Request", "text/plain", b"Bad Request");
        return;
    };
    let Some(proto) = parts.next() else {
        write_http_simple_response(&mut stream, "400 Bad Request", "text/plain", b"Bad Request");
        return;
    };
    if parts.next().is_some() || !proto.starts_with("HTTP/1.") {
        write_http_simple_response(&mut stream, "400 Bad Request", "text/plain", b"Bad Request");
        return;
    }
    if method != "GET" {
        write_http_simple_response(
            &mut stream,
            "405 Method Not Allowed",
            "text/plain",
            b"Method Not Allowed",
        );
        return;
    }

    match path {
        "/velox-update/manifest.json" => {
            if let Some(body) = build_manifest_response(updates_dir, cache, override_current_exe) {
                write_http_simple_response(
                    &mut stream,
                    "200 OK",
                    "application/json; charset=utf-8",
                    &body,
                );
            } else {
                write_http_simple_response(
                    &mut stream,
                    "500 Internal Server Error",
                    "text/plain",
                    b"Manifest Error",
                );
            }
        }
        "/velox-update/Velox.exe" => {
            if let Some((bin, from_updates_dir)) =
                resolve_windows_serve_binary(updates_dir, override_current_exe)
            {
                stream_file_response(&mut stream, &bin, from_updates_dir);
            } else {
                write_http_simple_response(&mut stream, "404 Not Found", "text/plain", b"Not Found");
            }
        }
        "/velox-update/Velox-Android.apk" => {
            let apk = updates_dir.join("Velox-Android.apk");
            if is_safe_non_reparse_dir(updates_dir) && is_safe_non_reparse_file(&apk) {
                stream_file_response(&mut stream, &apk, true);
            } else {
                write_http_simple_response(&mut stream, "404 Not Found", "text/plain", b"Not Found");
            }
        }
        _ => {
            write_http_simple_response(&mut stream, "404 Not Found", "text/plain", b"Not Found");
        }
    }
}

// ---------------------------------------------------------------------------
// HTTP / WinHTTP TLS 1.3 Clients
// ---------------------------------------------------------------------------

fn find_header_end(buf: &[u8]) -> Option<(usize, usize)> {
    for i in 0..buf.len() {
        if buf.get(i..i + 4) == Some(b"\r\n\r\n") {
            return Some((i, i + 4));
        }
        if buf.get(i..i + 2) == Some(b"\n\n") {
            return Some((i, i + 2));
        }
    }
    None
}

fn http_peer_get_to_sink<F>(
    addr: SocketAddr,
    path: &str,
    connect_timeout: Duration,
    io_timeout: Duration,
    max_bytes: u64,
    mut sink: F,
) -> Result<(), String>
where
    F: FnMut(&[u8]) -> Result<(), String>,
{
    if !is_tailscale_or_loopback_source(addr.ip()) {
        return Err("host peer non consentito".to_owned());
    }
    if path.is_empty()
        || !path.starts_with('/')
        || path.bytes().any(|b| matches!(b, b'\r' | b'\n' | b'\0' | b' '))
    {
        return Err("percorso HTTP peer non valido".to_owned());
    }

    let host_header = format_host_port(addr.ip(), addr.port());
    let mut stream = TcpStream::connect_timeout(&addr, connect_timeout)
        .map_err(|e| format!("connessione peer fallita: {e}"))?;
    let _ = stream.set_read_timeout(Some(io_timeout));
    let _ = stream.set_write_timeout(Some(io_timeout));

    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host_header}\r\nUser-Agent: {USER_AGENT}\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("invio richiesta peer fallito: {e}"))?;
    let _ = stream.flush();

    let mut header_buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 4096];
    let (hdr_end, body_start) = loop {
        if header_buf.len() >= MAX_HTTP_RESPONSE_HEADER_BYTES {
            return Err("header HTTP peer troppo grande".to_owned());
        }
        let n = match stream.read(&mut tmp) {
            Ok(n) => n,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(format!("lettura risposta peer fallita: {err}")),
        };
        if n == 0 {
            return Err("risposta HTTP peer incompleta".to_owned());
        }
        header_buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_header_end(&header_buf) {
            break pos;
        }
    };

    let head_str = std::str::from_utf8(&header_buf[..hdr_end])
        .map_err(|_| "header HTTP peer non UTF-8".to_owned())?;
    let mut lines = head_str.lines();
    let status_line = lines
        .next()
        .ok_or_else(|| "status line HTTP peer mancante".to_owned())?;
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| "status code HTTP peer non valido".to_owned())?;
    if status_code != 200 {
        return Err(format!("peer HTTP {status_code}"));
    }

    let mut content_length: Option<u64> = None;
    for line in lines {
        let Some((name, val)) = line.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            let parsed_len = val
                .trim()
                .parse::<u64>()
                .map_err(|_| "Content-Length non valido".to_owned())?;
            if parsed_len > max_bytes {
                return Err("risposta peer supera dimensione massima".to_owned());
            }
            content_length = Some(parsed_len);
        } else if name.trim().eq_ignore_ascii_case("transfer-encoding")
            && val.to_ascii_lowercase().contains("chunked")
        {
            return Err("Transfer-Encoding chunked non supportato su peer".to_owned());
        }
    }

    let mut total_received: u64 = 0;
    let leftover = &header_buf[body_start..];
    if !leftover.is_empty() {
        let take_len = match content_length {
            Some(cl) => (leftover.len() as u64).min(cl) as usize,
            None => leftover.len(),
        };
        total_received = total_received.saturating_add(take_len as u64);
        if total_received > max_bytes {
            return Err("risposta peer supera dimensione massima".to_owned());
        }
        sink(&leftover[..take_len])?;
    }

    let mut chunk = [0u8; 64 * 1024];
    loop {
        if content_length.is_some_and(|cl| total_received >= cl) {
            break;
        }
        let n = match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(format!("lettura corpo peer fallita: {err}")),
        };
        let to_take = match content_length {
            Some(cl) => (n as u64).min(cl.saturating_sub(total_received)) as usize,
            None => n,
        };
        if to_take == 0 {
            break;
        }
        total_received = total_received.saturating_add(to_take as u64);
        if total_received > max_bytes {
            return Err("risposta peer supera dimensione massima".to_owned());
        }
        sink(&chunk[..to_take])?;
    }

    if content_length.is_some_and(|cl| total_received < cl) {
        return Err("download peer troncato".to_owned());
    }

    Ok(())
}

enum HttpsError {
    #[cfg(windows)]
    HttpStatus(u32),
    Transport(String),
}

impl HttpsError {
    fn into_message(self) -> String {
        match self {
            #[cfg(windows)]
            Self::HttpStatus(code) => format!("HTTP {code}"),
            Self::Transport(msg) => msg,
        }
    }
}

#[cfg(windows)]
fn https_get_to_sink<F>(
    initial_url: &str,
    api_extra_headers: &[&str],
    github_token_for_api_host: Option<&str>,
    max_bytes: u64,
    mut sink: F,
) -> Result<(), HttpsError>
where
    F: FnMut(&[u8]) -> Result<(), String>,
{
    use windows::core::PCWSTR;
    use windows::Win32::Networking::WinHttp::{
        WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
        WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_FLAG_SECURE,
        WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3,
        WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
        WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION,
        WINHTTP_QUERY_STATUS_CODE,
    };

    struct WinHttpHandle(*mut core::ffi::c_void);

    impl Drop for WinHttpHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn encode_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let ua_w = encode_wide_null(USER_AGENT);
    let mut raw_session = unsafe {
        WinHttpOpen(
            PCWSTR::from_raw(ua_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    };
    if raw_session.is_null() {
        raw_session = unsafe {
            WinHttpOpen(
                PCWSTR::from_raw(ua_w.as_ptr()),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        };
    }
    if raw_session.is_null() {
        return Err(HttpsError::Transport(
            "WinHttpOpen non riuscito".to_owned(),
        ));
    }
    let session = WinHttpHandle(raw_session);

    let _ = unsafe { WinHttpSetTimeouts(session.0, 5_000, 8_000, 10_000, 30_000) };

    let tls12_13 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
    if unsafe {
        WinHttpSetOption(
            Some(session.0.cast_const()),
            WINHTTP_OPTION_SECURE_PROTOCOLS,
            Some(&tls12_13.to_ne_bytes()),
        )
    }
    .is_err()
    {
        let tls12 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
        let _ = unsafe {
            WinHttpSetOption(
                Some(session.0.cast_const()),
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                Some(&tls12.to_ne_bytes()),
            )
        };
    }

    let mut current_url = initial_url.to_owned();
    let verb_w = encode_wide_null("GET");

    for _hop in 0..=MAX_REDIRECTS {
        let parsed = parse_url(&current_url).map_err(HttpsError::Transport)?;
        if !parsed.is_https {
            return Err(HttpsError::Transport(
                "rifiutato downgrade non-HTTPS".to_owned(),
            ));
        }

        let host_w = encode_wide_null(&parsed.host);
        let raw_conn = unsafe {
            WinHttpConnect(
                session.0,
                PCWSTR::from_raw(host_w.as_ptr()),
                parsed.port,
                0,
            )
        };
        if raw_conn.is_null() {
            return Err(HttpsError::Transport(
                "WinHttpConnect non riuscito".to_owned(),
            ));
        }
        let conn = WinHttpHandle(raw_conn);

        let path_w = encode_wide_null(&parsed.path_and_query);
        let raw_req = unsafe {
            WinHttpOpenRequest(
                conn.0,
                PCWSTR::from_raw(verb_w.as_ptr()),
                PCWSTR::from_raw(path_w.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            )
        };
        if raw_req.is_null() {
            return Err(HttpsError::Transport(
                "WinHttpOpenRequest non riuscito".to_owned(),
            ));
        }
        let req = WinHttpHandle(raw_req);

        // Disable automatic redirects so Authorization tokens are NEVER leaked to redirect targets.
        let no_redirect = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
        unsafe {
            WinHttpSetOption(
                Some(req.0.cast_const()),
                WINHTTP_OPTION_REDIRECT_POLICY,
                Some(&no_redirect.to_ne_bytes()),
            )
        }
        .map_err(|e| HttpsError::Transport(format!("configurazione redirect fallita: {e}")))?;

        let is_github_api = parsed.host.eq_ignore_ascii_case(GITHUB_API_HOST);
        if is_github_api {
            for header in api_extra_headers {
                let h_u16: Vec<u16> = header.encode_utf16().collect();
                unsafe {
                    WinHttpAddRequestHeaders(
                        req.0,
                        &h_u16,
                        WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
                    )
                }
                .map_err(|e| HttpsError::Transport(format!("header HTTP fallito: {e}")))?;
            }
            if let Some(token) = github_token_for_api_host {
                let auth_header = format!("Authorization: Bearer {token}\r\n");
                let h_u16: Vec<u16> = auth_header.encode_utf16().collect();
                unsafe {
                    WinHttpAddRequestHeaders(
                        req.0,
                        &h_u16,
                        WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
                    )
                }
                .map_err(|e| HttpsError::Transport(format!("header auth fallito: {e}")))?;
            }
        }

        unsafe { WinHttpSendRequest(req.0, None, None, 0, 0, 0) }
            .map_err(|e| HttpsError::Transport(format!("invio HTTPS fallito: {e}")))?;
        unsafe { WinHttpReceiveResponse(req.0, std::ptr::null_mut()) }
            .map_err(|e| HttpsError::Transport(format!("risposta HTTPS fallita: {e}")))?;

        let mut status_code: u32 = 0;
        let mut status_size = std::mem::size_of::<u32>() as u32;
        let mut header_idx: u32 = 0;
        unsafe {
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(std::ptr::from_mut(&mut status_code).cast::<core::ffi::c_void>()),
                &mut status_size,
                &mut header_idx,
            )
        }
        .map_err(|e| HttpsError::Transport(format!("lettura status HTTPS fallita: {e}")))?;

        if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
            let mut loc_bytes: u32 = 0;
            let mut loc_idx: u32 = 0;
            let _ = unsafe {
                WinHttpQueryHeaders(
                    req.0,
                    WINHTTP_QUERY_LOCATION,
                    PCWSTR::null(),
                    None,
                    &mut loc_bytes,
                    &mut loc_idx,
                )
            };
            if loc_bytes == 0 || loc_bytes > 8192 {
                return Err(HttpsError::Transport(
                    "redirect HTTPS senza Location valida".to_owned(),
                ));
            }
            let mut wide = vec![0u16; (loc_bytes as usize).div_ceil(2)];
            let mut actual_bytes = (wide.len() * 2) as u32;
            loc_idx = 0;
            unsafe {
                WinHttpQueryHeaders(
                    req.0,
                    WINHTTP_QUERY_LOCATION,
                    PCWSTR::null(),
                    Some(wide.as_mut_ptr().cast::<core::ffi::c_void>()),
                    &mut actual_bytes,
                    &mut loc_idx,
                )
            }
            .map_err(|e| HttpsError::Transport(format!("lettura Location fallita: {e}")))?;
            let char_len = (actual_bytes as usize / 2).min(wide.len());
            let next_loc = String::from_utf16_lossy(&wide[..char_len])
                .trim_end_matches('\0')
                .trim()
                .to_owned();
            if starts_with_https_ignore_ascii_case(&next_loc) {
                current_url = next_loc;
                continue;
            }
            if next_loc.starts_with('/') {
                let host_fmt = if parsed.host.contains(':') {
                    format!("[{}]", parsed.host)
                } else {
                    parsed.host.clone()
                };
                current_url = format!("https://{host_fmt}:{}{next_loc}", parsed.port);
                continue;
            }
            return Err(HttpsError::Transport(
                "rifiutato redirect non-HTTPS".to_owned(),
            ));
        }

        if status_code != 200 {
            return Err(HttpsError::HttpStatus(status_code));
        }

        let mut buf = [0u8; 64 * 1024];
        let mut total_read: u64 = 0;
        loop {
            let mut available: u32 = 0;
            unsafe { WinHttpQueryDataAvailable(req.0, &mut available) }
                .map_err(|e| HttpsError::Transport(format!("lettura dati HTTPS fallita: {e}")))?;
            if available == 0 {
                break;
            }
            let mut remaining = available;
            while remaining > 0 {
                let to_read = (remaining as usize).min(buf.len()) as u32;
                let mut read_now: u32 = 0;
                unsafe {
                    WinHttpReadData(
                        req.0,
                        buf.as_mut_ptr().cast::<core::ffi::c_void>(),
                        to_read,
                        &mut read_now,
                    )
                }
                .map_err(|e| HttpsError::Transport(format!("WinHttpReadData fallita: {e}")))?;
                if read_now == 0 {
                    break;
                }
                total_read = total_read.saturating_add(u64::from(read_now));
                if total_read > max_bytes {
                    return Err(HttpsError::Transport(
                        "risposta HTTPS supera dimensione massima".to_owned(),
                    ));
                }
                sink(&buf[..read_now as usize]).map_err(HttpsError::Transport)?;
                remaining = remaining.saturating_sub(read_now);
            }
        }

        return Ok(());
    }

    Err(HttpsError::Transport("troppi redirect HTTPS".to_owned()))
}

#[cfg(not(windows))]
fn https_get_to_sink<F>(
    _initial_url: &str,
    _api_extra_headers: &[&str],
    _github_token_for_api_host: Option<&str>,
    _max_bytes: u64,
    _sink: F,
) -> Result<(), HttpsError>
where
    F: FnMut(&[u8]) -> Result<(), String>,
{
    Err(HttpsError::Transport(
        "WinHTTP disponibile solo su Windows".to_owned(),
    ))
}

// ---------------------------------------------------------------------------
// B) Update Checker (Peers TCP 47987 + GitHub Releases TLS 1.3)
// ---------------------------------------------------------------------------

fn read_optional_github_token(config_dir: &Path) -> Option<String> {
    let raw = fs::read_to_string(config_dir.join("github.token")).ok()?;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed
            .bytes()
            .any(|b| matches!(b, b'\r' | b'\n' | b'\0' | b' ' | b'\t'))
        {
            return None;
        }
        return Some(trimmed.to_owned());
    }
    None
}

fn format_host_port(ip: IpAddr, port: u16) -> String {
    match ip {
        IpAddr::V4(v4) => format!("{v4}:{port}"),
        IpAddr::V6(v6) => format!("[{v6}]:{port}"),
    }
}

fn parse_peer_manifest_update(
    manifest_json: &str,
    peer_ip: IpAddr,
    peer_port: u16,
) -> Option<AvailableUpdate> {
    let version = json_get_string(manifest_json, "version")
        .filter(|v| parse_semver(v).is_some())?;
    let raw_url = json_get_string(manifest_json, "windows_url")?;
    if !is_safe_peer_update_path(&raw_url) {
        return None;
    }

    let sha256_raw = json_get_string(manifest_json, "windows_sha256")?;
    let sha256 = normalize_sha256_hex(&sha256_raw)?;

    let size = json_get_u64(manifest_json, "windows_size");
    if size.is_some_and(|sz| !(MIN_UPDATE_EXE_BYTES..=MAX_UPDATE_EXE_BYTES).contains(&sz)) {
        return None;
    }

    let host_port = format_host_port(peer_ip, peer_port);
    let download_url = format!("http://{host_port}{raw_url}");
    let is_installer = raw_url
        .to_ascii_lowercase()
        .ends_with("/velox-setup.exe");

    Some(AvailableUpdate {
        version,
        download_url,
        sha256: Some(sha256),
        size,
        source_label: format!("Peer {peer_ip}"),
        use_github_auth: false,
        is_installer,
    })
}

fn check_peer_addr_for_update(addr: SocketAddr) -> Result<AvailableUpdate, String> {
    let mut body = Vec::with_capacity(512);
    http_peer_get_to_sink(
        addr,
        "/velox-update/manifest.json",
        PEER_CONNECT_TIMEOUT,
        Duration::from_secs(3),
        MAX_MANIFEST_BYTES as u64,
        |chunk| {
            body.extend_from_slice(chunk);
            Ok(())
        },
    )?;
    let text = String::from_utf8(body).map_err(|_| "manifest peer non UTF-8".to_owned())?;
    parse_peer_manifest_update(&text, addr.ip(), addr.port())
        .ok_or_else(|| "manifest peer non valido o senza SHA-256".to_owned())
}

#[cfg(any(windows, test))]
fn parse_github_release_update(
    release_json: &str,
    has_token: bool,
) -> Result<Option<AvailableUpdate>, String> {
    let version = json_get_string(release_json, "tag_name")
        .filter(|v| parse_semver(v).is_some())
        .ok_or_else(|| "tag_name GitHub non valido".to_owned())?;

    let mut fallback_exe: Option<AvailableUpdate> = None;

    for asset in json_get_array_objects(release_json, "assets") {
        let Some(name) = json_get_string(asset, "name") else {
            continue;
        };
        let is_installer = if name.eq_ignore_ascii_case("Velox-Setup.exe") {
            true
        } else if name.eq_ignore_ascii_case("Velox.exe") {
            false
        } else {
            continue;
        };

        let api_url = json_get_string(asset, "url");
        let browser_url = json_get_string(asset, "browser_download_url");
        let (download_url, use_github_auth) = if has_token {
            match api_url {
                Some(u) if starts_with_https_ignore_ascii_case(&u) => (u, true),
                _ => match browser_url {
                    Some(u) if starts_with_https_ignore_ascii_case(&u) => (u, false),
                    _ => continue,
                },
            }
        } else {
            match browser_url {
                Some(u) if starts_with_https_ignore_ascii_case(&u) => (u, false),
                _ => continue,
            }
        };

        let sha256 = match json_get_string(asset, "digest") {
            Some(raw_digest) => match normalize_sha256_hex(&raw_digest) {
                Some(hex) => Some(hex),
                None => return Err("digest SHA-256 asset GitHub malformato".to_owned()),
            },
            None => None,
        };
        let size = json_get_u64(asset, "size");
        if size.is_some_and(|sz| !(MIN_UPDATE_EXE_BYTES..=MAX_UPDATE_EXE_BYTES).contains(&sz)) {
            return Err(format!("dimensione asset {name} su GitHub non valida"));
        }

        let candidate = AvailableUpdate {
            version: version.clone(),
            download_url,
            sha256,
            size,
            source_label: "GitHub".to_owned(),
            use_github_auth,
            is_installer,
        };
        if is_installer {
            return Ok(Some(candidate));
        }
        if fallback_exe.is_none() {
            fallback_exe = Some(candidate);
        }
    }

    Ok(fallback_exe)
}

#[cfg(any(windows, test))]
fn is_valid_cloud_windows_release_url(url: &str) -> bool {
    let trimmed = url.trim();
    if !trimmed.starts_with(ALLOWED_CLOUD_WINDOWS_DOWNLOAD_PREFIX) {
        return false;
    }
    let tail = &trimmed[ALLOWED_CLOUD_WINDOWS_DOWNLOAD_PREFIX.len()..];
    if tail.is_empty() || tail.contains("..") {
        return false;
    }
    !trimmed.bytes().any(|b| {
        b < 0x21 || b == 0x7F || matches!(b, b'?' | b'#' | b'@' | b'\\' | b'"' | b'<' | b'>')
    })
}

#[cfg(any(windows, test))]
fn parse_cloud_latest_release_update(json: &str) -> Result<Option<AvailableUpdate>, String> {
    if find_json_field(json, "ok").map(str::trim) != Some("true") {
        return Err("risposta cloud latest-release non valida (ok != true)".to_owned());
    }
    let version = json_get_string(json, "version")
        .or_else(|| json_get_string(json, "tag"))
        .filter(|v| parse_semver(v).is_some())
        .ok_or_else(|| "versione cloud latest-release non valida".to_owned())?;

    let Some(windows_url) = json_get_string(json, "windows_url")
        .filter(|s| !s.trim().is_empty())
    else {
        return Ok(None);
    };
    if !is_valid_cloud_windows_release_url(&windows_url) {
        return Err(crate::i18n::tr(
            "URL download cloud rifiutato: prefisso GitHub Releases ufficiale non valido",
        )
        .to_owned());
    }

    let sha256_raw = json_get_string(json, "windows_sha256")
        .ok_or_else(|| "windows_sha256 mancante nella risposta cloud".to_owned())?;
    let sha256 = normalize_sha256_hex(&sha256_raw)
        .ok_or_else(|| "windows_sha256 non valido (richiesti 64 caratteri hex)".to_owned())?;

    let size = json_get_u64(json, "windows_size");
    if size.is_some_and(|sz| !(MIN_UPDATE_EXE_BYTES..=MAX_UPDATE_EXE_BYTES).contains(&sz)) {
        return Err("dimensione windows_size nella risposta cloud fuori limiti".to_owned());
    }

    let is_installer = match find_json_field(json, "windows_is_installer").map(str::trim) {
        Some("true") => true,
        Some("false") => false,
        _ => windows_url
            .to_ascii_lowercase()
            .ends_with("/velox-setup.exe"),
    };

    Ok(Some(AvailableUpdate {
        version,
        download_url: windows_url,
        sha256: Some(sha256),
        size,
        source_label: "Velox Cloud".to_owned(),
        use_github_auth: false,
        is_installer,
    }))
}

#[cfg(windows)]
fn check_cloud_release_for_update() -> Result<Option<AvailableUpdate>, String> {
    let mut body = Vec::with_capacity(2048);
    https_get_to_sink(
        CLOUD_LATEST_RELEASE_URL,
        &[],
        None,
        MAX_MANIFEST_BYTES as u64,
        |chunk| {
            body.extend_from_slice(chunk);
            Ok(())
        },
    )
    .map_err(|err| {
        let detail = err.into_message();
        crate::i18n::pick(
            format!("Velox Cloud non raggiungibile: {detail}"),
            format!("Velox Cloud unreachable: {detail}"),
        )
    })?;
    let text = String::from_utf8(body)
        .map_err(|_| "risposta Velox Cloud latest-release non UTF-8".to_owned())?;
    parse_cloud_latest_release_update(&text)
}

#[cfg(not(windows))]
fn check_cloud_release_for_update() -> Result<Option<AvailableUpdate>, String> {
    Err(crate::i18n::tr("controllo Velox Cloud disponibile solo su Windows").to_owned())
}

#[cfg(windows)]
fn check_github_for_update(config_dir: &Path) -> Result<Option<AvailableUpdate>, String> {
    let token = read_optional_github_token(config_dir);
    let url = format!("https://{GITHUB_API_HOST}{GITHUB_LATEST_API_PATH}");
    let headers = [
        "Accept: application/vnd.github+json\r\n",
        "X-GitHub-Api-Version: 2022-11-28\r\n",
    ];
    let mut body = Vec::with_capacity(4096);
    match https_get_to_sink(
        &url,
        &headers,
        token.as_deref(),
        MAX_MANIFEST_BYTES as u64,
        |chunk| {
            body.extend_from_slice(chunk);
            Ok(())
        },
    ) {
        Ok(()) => {
            let text =
                String::from_utf8(body).map_err(|_| "risposta GitHub non UTF-8".to_owned())?;
            parse_github_release_update(&text, token.is_some())
        }
        Err(HttpsError::HttpStatus(404)) => Err(if token.is_some() {
            crate::i18n::tr("nessuna release su GitHub (404)").to_owned()
        } else {
            crate::i18n::tr("GitHub 404 (repo privato o nessuna release)").to_owned()
        }),
        Err(err) => {
            let detail = err.into_message();
            Err(crate::i18n::pick(
                format!("GitHub non raggiungibile: {detail}"),
                format!("GitHub unreachable: {detail}"),
            ))
        }
    }
}

#[cfg(not(windows))]
fn check_github_for_update(_config_dir: &Path) -> Result<Option<AvailableUpdate>, String> {
    Err(crate::i18n::tr("controllo GitHub disponibile solo su Windows").to_owned())
}

/// Checks local Tailscale/LAN peers (TCP 47987) and GitHub Releases API for a version strictly
/// newer than `APP_VERSION`, returning the highest available version.
pub fn check_for_update(
    config_dir: &Path,
    candidate_peer_ips: &[String],
) -> Result<Option<AvailableUpdate>, String> {
    let mut best: Option<AvailableUpdate> = None;
    let mut any_source_ok = false;
    let mut last_err: Option<String> = None;

    // Source 1: Tailscale CGNAT / loopback peers on TCP 47987 (never untrusted shared LANs),
    // probed concurrently so offline devices never block reaching an active host over WAN.
    let mut seen_ips = HashSet::new();
    let mut probe_ips: Vec<IpAddr> = Vec::new();
    if is_readable_file(&config_dir.join("updates").join("manifest.json")) {
        let lo = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
        if seen_ips.insert(lo) {
            probe_ips.push(lo);
        }
    }
    for raw_ip in candidate_peer_ips {
        let Ok(ip) = raw_ip.trim().parse::<IpAddr>() else {
            continue;
        };
        if !is_tailscale_or_loopback_source(ip) || !seen_ips.insert(ip) {
            continue;
        }
        probe_ips.push(ip);
        if probe_ips.len() >= MAX_PARALLEL_PEER_PROBES {
            break;
        }
    }

    let probed_peers = !probe_ips.is_empty();
    let peer_results: Vec<(IpAddr, Result<AvailableUpdate, String>)> = std::thread::scope(|scope| {
        let handles: Vec<_> = probe_ips
            .into_iter()
            .map(|ip| {
                scope.spawn(move || {
                    (
                        ip,
                        check_peer_addr_for_update(SocketAddr::new(ip, UPDATE_HTTP_PORT)),
                    )
                })
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|h| h.join().ok())
            .collect()
    });

    for (ip, res) in peer_results {
        match res {
            Ok(candidate) => {
                any_source_ok = true;
                if is_newer_version(APP_VERSION, &candidate.version)
                    && best
                        .as_ref()
                        .is_none_or(|b| is_newer_version(&b.version, &candidate.version))
                {
                    best = Some(candidate);
                }
            }
            Err(err) => {
                tracing::debug!(peer = %ip, error = %err, "peer update check skipped");
                last_err = Some(err);
            }
        }
    }

    // Source 2: Global Zero-Token Cloud HTTPS release endpoint (`velox-signaling.vercel.app`).
    match check_cloud_release_for_update() {
        Ok(Some(candidate)) => {
            any_source_ok = true;
            if is_newer_version(APP_VERSION, &candidate.version)
                && best
                    .as_ref()
                    .is_none_or(|b| is_newer_version(&b.version, &candidate.version))
            {
                best = Some(candidate);
            }
        }
        Ok(None) => {
            any_source_ok = true;
        }
        Err(err) => {
            tracing::debug!(error = %err, "Cloud zero-token release check unavailable");
            last_err = Some(err);
        }
    }

    // Source 3: GitHub Releases API via Win32 WinHTTP TLS 1.3.
    match check_github_for_update(config_dir) {
        Ok(Some(candidate)) => {
            any_source_ok = true;
            if is_newer_version(APP_VERSION, &candidate.version)
                && best
                    .as_ref()
                    .is_none_or(|b| is_newer_version(&b.version, &candidate.version))
            {
                best = Some(candidate);
            }
        }
        Ok(None) => {
            any_source_ok = true;
        }
        Err(err) => {
            tracing::debug!(error = %err, "GitHub update check unavailable");
            if probed_peers && err.contains("404") {
                last_err = Some(
                    crate::i18n::tr(
                        "nessun PC host v0.4+ raggiungibile su Tailscale (GitHub privato)",
                    )
                    .to_owned(),
                );
            } else {
                last_err = Some(err);
            }
        }
    }

    if best.is_some() || any_source_ok {
        Ok(best)
    } else {
        Err(last_err.unwrap_or_else(|| {
            crate::i18n::tr("nessuna sorgente di aggiornamento raggiungibile").to_owned()
        }))
    }
}

// ---------------------------------------------------------------------------
// C) 1-Click Download, Verification, and Atomic Self-Apply
// ---------------------------------------------------------------------------

struct StagedFileGuard {
    path: PathBuf,
    armed: bool,
}

impl StagedFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StagedFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn local_appdata_velox_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(|base| PathBuf::from(base).join("Velox"))
}

fn create_local_appdata_staging_file_named(filename: &str) -> Result<(PathBuf, File, bool), String> {
    let fallback_dir = local_appdata_velox_dir().ok_or_else(|| {
        crate::i18n::tr("Cartella %LOCALAPPDATA%\\Velox non disponibile.").to_owned()
    })?;
    fs::create_dir_all(&fallback_dir).map_err(|_| {
        crate::i18n::tr("Impossibile creare %LOCALAPPDATA%\\Velox per lo staging.").to_owned()
    })?;
    if !is_safe_non_reparse_dir(&fallback_dir) {
        return Err(crate::i18n::tr(
            "Cartella %LOCALAPPDATA%\\Velox non sicura (symlink o reparse point).",
        )
        .to_owned());
    }
    let fallback_staged = fallback_dir.join(filename);
    if let Ok(meta) = fs::symlink_metadata(&fallback_staged) {
        #[cfg(windows)]
        let is_reparse = {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
            (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
        };
        #[cfg(not(windows))]
        let is_reparse = false;
        if meta.file_type().is_symlink() || meta.is_dir() || is_reparse {
            return Err(crate::i18n::tr(
                "File temporaneo di aggiornamento non sicuro (symlink/reparse).",
            )
            .to_owned());
        }
    }
    let file = File::create(&fallback_staged).map_err(|_| {
        crate::i18n::tr("Impossibile scrivere file temporaneo di aggiornamento.").to_owned()
    })?;
    Ok((fallback_staged, file, true))
}

fn create_local_appdata_staging_file() -> Result<(PathBuf, File, bool), String> {
    create_local_appdata_staging_file_named(STAGED_EXE_FILENAME)
}

fn create_staging_file(
    current_exe: &Path,
    prefer_local_appdata: bool,
) -> Result<(PathBuf, File, bool), String> {
    if prefer_local_appdata {
        return create_local_appdata_staging_file();
    }
    let dir = current_exe.parent().ok_or_else(|| {
        crate::i18n::tr("Cartella di installazione non scrivibile.").to_owned()
    })?;
    let staged = dir.join(STAGED_EXE_FILENAME);
    match File::create(&staged) {
        Ok(file) => Ok((staged, file, false)),
        Err(err) if err.kind() == ErrorKind::PermissionDenied => {
            create_local_appdata_staging_file()
        }
        Err(_) => Err(crate::i18n::tr("Cartella di installazione non scrivibile.").to_owned()),
    }
}

#[cfg(any(windows, test))]
fn quote_windows_cmdline_arg(arg: &std::ffi::OsStr) -> String {
    let s = arg.to_string_lossy();
    let needs_quotes = s.is_empty()
        || s.bytes()
            .any(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\x0B' | b'"'));
    if !needs_quotes {
        return s.into_owned();
    }
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in s.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..(backslashes * 2 + 1) {
                out.push('\\');
            }
            out.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            backslashes = 0;
            out.push(ch);
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

#[cfg(any(windows, test))]
fn join_windows_cmdline_args(args: &[OsString]) -> String {
    let mut out = String::new();
    for (idx, arg) in args.iter().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        out.push_str(&quote_windows_cmdline_arg(arg.as_os_str()));
    }
    out
}

#[cfg(windows)]
fn spawn_staged_updater_elevated(staged_path: &Path, args: &[OsString]) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let verb_w: Vec<u16> = "runas".encode_utf16().chain(std::iter::once(0)).collect();
    let file_w: Vec<u16> = staged_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let params = join_windows_cmdline_args(args);
    let params_w: Vec<u16> = params.encode_utf16().chain(std::iter::once(0)).collect();
    let dir_w: Vec<u16> = staged_path
        .parent()
        .map(|p| {
            p.as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        })
        .unwrap_or_else(|| vec![0]);

    // SAFETY: All UTF-16 pointers are null-terminated and valid for the duration of `ShellExecuteW`.
    let res = unsafe {
        ShellExecuteW(
            HWND::default(),
            PCWSTR::from_raw(verb_w.as_ptr()),
            PCWSTR::from_raw(file_w.as_ptr()),
            PCWSTR::from_raw(params_w.as_ptr()),
            PCWSTR::from_raw(dir_w.as_ptr()),
            SW_HIDE,
        )
    };
    if (res.0 as isize) <= 32 {
        return Err(crate::i18n::pick(
            format!("elevazione UAC rifiutata o fallita (codice {})", res.0 as isize),
            format!("UAC elevation declined or failed (code {})", res.0 as isize),
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
fn spawn_staged_updater_elevated(_staged_path: &Path, _args: &[OsString]) -> Result<(), String> {
    Err(crate::i18n::tr("elevazione UAC disponibile solo su Windows").to_owned())
}

/// Strips `--cleanup-staged <path>` pairs from CLI arguments while preserving all other arguments.
pub fn strip_cleanup_staged_args(args: &[OsString]) -> Vec<OsString> {
    let mut out = Vec::with_capacity(args.len());
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg.to_str() == Some("--cleanup-staged") {
            let _ = iter.next();
            continue;
        }
        out.push(arg.clone());
    }
    out
}

/// Downloads, verifies (size + PE `"MZ"` header + SHA-256), stages in the same directory as the
/// running executable, and launches the self-applying updater process. On `Ok(())`, the caller
/// must shut down immediately so the staged binary can atomically replace the executable and
/// restart Velox with its original CLI arguments preserved.
pub fn download_and_launch_updater(
    update: &AvailableUpdate,
    config_dir: &Path,
) -> Result<(), String> {
    let current_exe = std::env::current_exe().map_err(|e| {
        crate::i18n::pick(
            format!("impossibile determinare percorso eseguibile: {e}"),
            format!("unable to determine executable path: {e}"),
        )
    })?;
    let parsed_url = parse_url(&update.download_url)?;

    if update.is_installer {
        if update
            .sha256
            .as_deref()
            .and_then(normalize_sha256_hex)
            .is_none()
        {
            return Err(
                crate::i18n::tr("SHA-256 obbligatorio per l'installer Velox-Setup.exe").to_owned(),
            );
        }
        if !parsed_url.is_https {
            let peer_ip: IpAddr = parsed_url.host.parse().map_err(|_| {
                crate::i18n::tr("download installer consentito solo via HTTPS o peer Tailscale")
                    .to_owned()
            })?;
            if !is_tailscale_or_loopback_source(peer_ip) {
                return Err(
                    crate::i18n::tr("download installer HTTP bloccato per IP non Tailscale")
                        .to_owned(),
                );
            }
            if !is_safe_peer_update_path(&parsed_url.path_and_query) {
                return Err(crate::i18n::tr("percorso installer peer non consentito").to_owned());
            }
        }
    }

    if !parsed_url.is_https {
        let peer_ip: IpAddr = parsed_url.host.parse().map_err(|_| {
            crate::i18n::tr("download HTTP consentito solo da IP peer Tailscale/loopback")
                .to_owned()
        })?;
        if !is_tailscale_or_loopback_source(peer_ip) {
            return Err(
                crate::i18n::tr("download HTTP bloccato per IP non Tailscale/loopback").to_owned(),
            );
        }
        if !is_safe_peer_update_path(&parsed_url.path_and_query) {
            return Err(crate::i18n::tr("percorso aggiornamento peer non consentito").to_owned());
        }
        if update
            .sha256
            .as_deref()
            .and_then(normalize_sha256_hex)
            .is_none()
        {
            return Err(
                crate::i18n::tr("SHA-256 obbligatorio per aggiornamenti peer HTTP").to_owned(),
            );
        }
    }

    let service_installed = crate::service::is_velox_service_installed();
    let elevated = crate::input::win32::is_current_process_elevated();
    // Stage Inno Setup installer strictly in `%LOCALAPPDATA%\Velox\Velox-Setup-update.exe`
    // (non-reparse dir) so Program Files and Desktop stay clean. For direct EXE updates, stage in
    // `%LOCALAPPDATA%\Velox\Velox-staged.exe` whenever `VeloxService` is installed.
    let (staged_path, mut file, used_local_fallback) = if update.is_installer {
        create_local_appdata_staging_file_named(STAGED_INSTALLER_FILENAME)?
    } else {
        create_staging_file(&current_exe, service_installed)?
    };
    let mut staged_guard = StagedFileGuard::new(staged_path.clone());

    let mut hasher = Sha256::new();
    let mut total_bytes: u64 = 0;
    let mut magic = [0u8; 2];
    let mut magic_len: usize = 0;

    let write_res = {
        let mut sink = |chunk: &[u8]| -> Result<(), String> {
            let next_total = total_bytes.saturating_add(chunk.len() as u64);
            if next_total > MAX_UPDATE_EXE_BYTES {
                return Err(crate::i18n::tr("file aggiornamento troppo grande").to_owned());
            }
            if magic_len < 2 {
                let take = (2 - magic_len).min(chunk.len());
                magic[magic_len..magic_len + take].copy_from_slice(&chunk[..take]);
                magic_len += take;
            }
            hasher.update(chunk);
            file.write_all(chunk).map_err(|e| {
                crate::i18n::pick(
                    format!("scrittura file aggiornamento fallita: {e}"),
                    format!("failed to write update file: {e}"),
                )
            })?;
            total_bytes = next_total;
            Ok(())
        };

        if parsed_url.is_https {
            let token = if update.use_github_auth {
                read_optional_github_token(config_dir)
            } else {
                None
            };
            let api_headers: &[&str] = if update.use_github_auth {
                &[
                    "Accept: application/octet-stream\r\n",
                    "X-GitHub-Api-Version: 2022-11-28\r\n",
                ]
            } else {
                &[]
            };
            https_get_to_sink(
                &update.download_url,
                api_headers,
                token.as_deref(),
                MAX_UPDATE_EXE_BYTES,
                &mut sink,
            )
            .map_err(HttpsError::into_message)
        } else {
            let peer_ip: IpAddr = parsed_url.host.parse().map_err(|_| {
                crate::i18n::tr("download HTTP consentito solo da IP peer Tailscale/loopback")
                    .to_owned()
            })?;
            let addr = SocketAddr::new(peer_ip, parsed_url.port);
            http_peer_get_to_sink(
                addr,
                &parsed_url.path_and_query,
                PEER_CONNECT_TIMEOUT,
                DOWNLOAD_IO_TIMEOUT,
                MAX_UPDATE_EXE_BYTES,
                &mut sink,
            )
        }
    };

    write_res?;
    file.flush().map_err(|e| {
        crate::i18n::pick(
            format!("flush file aggiornamento fallito: {e}"),
            format!("failed to flush update file: {e}"),
        )
    })?;
    drop(file);

    if !(MIN_UPDATE_EXE_BYTES..=MAX_UPDATE_EXE_BYTES).contains(&total_bytes) {
        return Err(crate::i18n::pick(
            format!("dimensione eseguibile non valida ({total_bytes} byte)"),
            format!("invalid executable size ({total_bytes} bytes)"),
        ));
    }
    if magic_len < 2 || &magic != b"MZ" {
        return Err(
            crate::i18n::tr("file scaricato non è un eseguibile Windows valido").to_owned(),
        );
    }
    if let Some(expected_size) = update.size {
        if total_bytes != expected_size {
            return Err(crate::i18n::pick(
                format!(
                    "dimensione non corrispondente (attesi {expected_size}, ricevuti {total_bytes})"
                ),
                format!(
                    "file size mismatch (expected {expected_size}, received {total_bytes})"
                ),
            ));
        }
    }
    let computed_sha256 = encode_hex_lower(&hasher.finalize());
    if update
        .sha256
        .as_deref()
        .is_some_and(|exp| !computed_sha256.eq_ignore_ascii_case(exp))
    {
        return Err(
            crate::i18n::tr("verifica SHA-256 fallita: file corrotto o alterato").to_owned(),
        );
    }

    if update.is_installer {
        let installer_args: [OsString; 5] = [
            OsString::from("/VERYSILENT"),
            OsString::from("/SUPPRESSMSGBOXES"),
            OsString::from("/NORESTART"),
            OsString::from("/CLOSEAPPLICATIONS"),
            OsString::from("/SP-"),
        ];
        if !elevated {
            spawn_staged_updater_elevated(&staged_path, &installer_args)?;
        } else {
            let mut cmd = Command::new(&staged_path);
            cmd.args(&installer_args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            cmd.spawn().map_err(|e| {
                crate::i18n::pick(
                    format!("avvio installer aggiornamento fallito: {e}"),
                    format!("failed to launch update installer: {e}"),
                )
            })?;
        }
        staged_guard.disarm();
        return Ok(());
    }

    let orig_args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let preserved_args = strip_cleanup_staged_args(&orig_args);

    let needs_service_restart = service_installed || used_local_fallback;
    let mut apply_args = Vec::with_capacity(preserved_args.len() + 5);
    apply_args.push(OsString::from("--apply-update"));
    apply_args.push(OsString::from(std::process::id().to_string()));
    apply_args.push(current_exe.as_os_str().to_os_string());
    if needs_service_restart {
        apply_args.push(OsString::from("--service-restart"));
    }
    apply_args.push(OsString::from("--"));
    apply_args.extend(preserved_args);

    if !elevated && needs_service_restart {
        spawn_staged_updater_elevated(&staged_path, &apply_args)?;
    } else {
        let mut cmd = Command::new(&staged_path);
        cmd.args(&apply_args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd.spawn().map_err(|e| {
            crate::i18n::pick(
                format!("avvio updater staged fallito: {e}"),
                format!("failed to launch staged updater: {e}"),
            )
        })?;
    }

    staged_guard.disarm();
    Ok(())
}

#[cfg(windows)]
fn wait_for_pid_exit(pid: u32, timeout_ms: u32) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};

    let Ok(handle) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }) else {
        return;
    };
    if handle.is_invalid() {
        return;
    }
    unsafe {
        let _ = WaitForSingleObject(handle, timeout_ms);
        let _ = CloseHandle(handle);
    }
}

#[cfg(not(windows))]
fn wait_for_pid_exit(_pid: u32, _timeout_ms: u32) {}

fn is_allowed_target_exe_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| {
            name.eq_ignore_ascii_case("Velox.exe") || name.eq_ignore_ascii_case("velox-host.exe")
        })
}

fn is_staged_exe_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case(STAGED_EXE_FILENAME))
}

fn canonical_parents_match(a: &Path, b: &Path) -> bool {
    let (Some(pa), Some(pb)) = (a.parent(), b.parent()) else {
        return false;
    };
    let (Ok(ca), Ok(cb)) = (fs::canonicalize(pa), fs::canonicalize(pb)) else {
        return false;
    };
    ca == cb
}

fn is_in_canonical_dir(file_path: &Path, allowed_dir: Option<&Path>) -> bool {
    let (Some(parent), Some(dir)) = (file_path.parent(), allowed_dir) else {
        return false;
    };
    let (Ok(ca), Ok(cb)) = (fs::canonicalize(parent), fs::canonicalize(dir)) else {
        return false;
    };
    ca == cb
}

/// Returns `true` iff `path` begins with a local disk prefix matching `expected_drive`
/// (rejecting UNC, VerbatimUNC, relative, or non-system drive paths BEFORE touching the filesystem
/// so malicious `--cleanup-staged \\attacker\share\...` never triggers outbound SMB/NTLM traffic).
fn has_local_disk_prefix(path: &Path, expected_drive: u8) -> bool {
    match path.components().next() {
        Some(std::path::Component::Prefix(prefix)) => match prefix.kind() {
            std::path::Prefix::Disk(d) | std::path::Prefix::VerbatimDisk(d) => {
                d.eq_ignore_ascii_case(&expected_drive)
            }
            _ => false,
        },
        _ => false,
    }
}

/// Validates `<SystemDrive>\Users\<single_user>\AppData\Local\Velox\Velox-staged.exe` (non-reparse,
/// strictly on the real Windows system drive) so Over-The-Shoulder UAC (standard user approving
/// with a separate Administrator account) works cleanly without accepting UNC or external drives.
fn is_in_users_local_appdata_velox_dir(file_path: &Path) -> bool {
    #[cfg(windows)]
    let sys_drive = crate::service::system_drive_letter();
    #[cfg(not(windows))]
    let sys_drive = b'C';

    // Pre-I/O prefix guard: reject UNC / external drives before any `symlink_metadata` / `canonicalize`.
    if !has_local_disk_prefix(file_path, sys_drive) {
        return false;
    }
    if !is_staged_exe_name(file_path) || !is_safe_non_reparse_file(file_path) {
        return false;
    }
    let Some(velox_dir) = file_path.parent() else {
        return false;
    };
    if !is_safe_non_reparse_dir(velox_dir) {
        return false;
    }
    let Ok(canon_velox) = fs::canonicalize(velox_dir) else {
        return false;
    };
    if !has_local_disk_prefix(&canon_velox, sys_drive) {
        return false;
    }
    let comps: Vec<String> = canon_velox
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => s.to_str().map(|v| v.to_owned()),
            _ => None,
        })
        .collect();
    // Expect: ["Users", "<username>", "AppData", "Local", "Velox"]
    comps.len() == 5
        && comps[0].eq_ignore_ascii_case("Users")
        && !comps[1].is_empty()
        && comps[2].eq_ignore_ascii_case("AppData")
        && comps[3].eq_ignore_ascii_case("Local")
        && comps[4].eq_ignore_ascii_case("Velox")
}

fn validate_apply_update_paths_with(
    my_exe: &Path,
    target_exe: &Path,
    elevated: bool,
    fallback_dir: Option<&Path>,
) -> bool {
    let basic_ok = is_staged_exe_name(my_exe)
        && is_readable_file(my_exe)
        && is_allowed_target_exe_name(target_exe)
        && is_readable_file(target_exe);
    if !basic_ok {
        return false;
    }
    if canonical_parents_match(my_exe, target_exe) {
        return true;
    }
    elevated
        && (is_in_canonical_dir(my_exe, fallback_dir)
            || is_in_users_local_appdata_velox_dir(my_exe))
}

fn validate_apply_update_paths(my_exe: &Path, target_exe: &Path) -> bool {
    let fallback_dir = local_appdata_velox_dir();
    let elevated = crate::input::win32::is_current_process_elevated()
        || crate::service::is_running_as_system();
    validate_apply_update_paths_with(my_exe, target_exe, elevated, fallback_dir.as_deref())
}

fn has_service_restart_flag(args: &[OsString]) -> bool {
    let end = args
        .iter()
        .skip(3)
        .position(|a| a.to_str() == Some("--"))
        .map_or(args.len(), |pos| 3 + pos);
    args[3.min(args.len())..end]
        .iter()
        .any(|a| a.to_str() == Some("--service-restart"))
}

fn extract_forwarded_apply_args(args: &[OsString]) -> Vec<OsString> {
    let Some(sep_offset) = args.iter().skip(3).position(|a| a.to_str() == Some("--")) else {
        return Vec::new();
    };
    let after_sep = &args[3 + sep_offset + 1..];
    strip_cleanup_staged_args(after_sep)
}

fn apply_staged_binary_atomically(
    my_exe: &Path,
    target_exe: &Path,
    retry_delay: Duration,
) -> Result<(), String> {
    let expected_len = fs::metadata(my_exe)
        .ok()
        .map(|m| m.len())
        .filter(|&len| len > 0)
        .ok_or_else(|| "dimensione binario staged non valida".to_owned())?;
    let parent = target_exe
        .parent()
        .ok_or_else(|| "directory target non valida".to_owned())?;
    let target_name = target_exe
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "nome file target non valido".to_owned())?;

    let target_bak = parent.join(format!("{target_name}.bak"));
    let target_new = parent.join(format!("{target_name}.new"));
    let _ = fs::remove_file(&target_bak);
    let _ = fs::remove_file(&target_new);

    // Step 1: move existing executable aside into <target>.bak (retrying until lock clears).
    let mut moved_to_bak = false;
    for attempt in 0..15 {
        if fs::rename(target_exe, &target_bak).is_ok() {
            moved_to_bak = true;
            break;
        }
        if attempt < 14 {
            std::thread::sleep(retry_delay);
        }
    }
    if !moved_to_bak {
        return Err("impossibile spostare eseguibile corrente in backup".to_owned());
    }

    // Step 2: copy staged binary to <target>.new and atomically rename into place.
    let promote_res = fs::copy(my_exe, &target_new).and_then(|written| {
        if written != expected_len {
            Err(std::io::Error::new(
                ErrorKind::UnexpectedEof,
                "copia staged incompleta",
            ))
        } else {
            fs::rename(&target_new, target_exe)
        }
    });

    if let Err(err) = promote_res {
        let _ = fs::remove_file(&target_new);
        for attempt in 0..5 {
            if fs::rename(&target_bak, target_exe).is_ok() {
                break;
            }
            if attempt < 4 {
                std::thread::sleep(retry_delay);
            }
        }
        return Err(format!("sostituzione atomica fallita (rollback eseguito): {err}"));
    }

    let _ = fs::remove_file(&target_bak);
    Ok(())
}

fn spawn_relaunched_target(
    target_exe: &Path,
    forwarded_args: &[OsString],
    cleanup_staged: Option<&Path>,
) -> bool {
    let mut relaunch = Command::new(target_exe);
    if let Some(parent) = target_exe.parent() {
        relaunch.current_dir(parent);
    }
    relaunch
        .args(forwarded_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(staged) = cleanup_staged {
        relaunch.arg("--cleanup-staged").arg(staged);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        relaunch.creation_flags(CREATE_NO_WINDOW);
    }
    relaunch.spawn().is_ok()
}

#[cfg(windows)]
fn schedule_delete_on_reboot_best_effort(path: &Path) {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `wide` is null-terminated UTF-16; `PCWSTR::null()` schedules deletion on next reboot.
    let _ = unsafe {
        MoveFileExW(
            PCWSTR::from_raw(wide.as_ptr()),
            PCWSTR::null(),
            MOVEFILE_DELAY_UNTIL_REBOOT,
        )
    };
}

#[cfg(not(windows))]
fn schedule_delete_on_reboot_best_effort(_path: &Path) {}

/// Handles `--apply-update <old_pid> <target_exe_path> [-- <orig_args...>]` when launched from
/// a staged updater binary (`Velox-staged.exe`).
///
/// Returns `None` if `args` do not start with `--apply-update`.
pub fn run_apply_update_cli(args: &[OsString]) -> Option<ExitCode> {
    if args.first().and_then(|a| a.to_str()) != Some("--apply-update") {
        return None;
    }
    if args.len() < 3 {
        return Some(ExitCode::FAILURE);
    }

    let Some(old_pid) = args[1]
        .to_str()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|&pid| pid > 0 && pid != std::process::id())
    else {
        return Some(ExitCode::FAILURE);
    };

    let target_exe = PathBuf::from(&args[2]);
    let Ok(my_exe) = std::env::current_exe() else {
        return Some(ExitCode::FAILURE);
    };
    if !validate_apply_update_paths(&my_exe, &target_exe) {
        return Some(ExitCode::FAILURE);
    }

    let service_restart = has_service_restart_flag(args);
    let forwarded_args = extract_forwarded_apply_args(args);

    // Wait deterministically for the previous Velox process to exit and release its EXE lock.
    wait_for_pid_exit(old_pid, 10_000);

    let should_manage_service = service_restart || crate::service::is_velox_service_installed();
    let stopped_service = if should_manage_service {
        match crate::service::stop_velox_service(Duration::from_secs(10)) {
            Ok(stopped) => stopped,
            Err(err) => {
                tracing::error!(error = %err, "stop_velox_service failed during --apply-update");
                let _ = spawn_relaunched_target(&target_exe, &forwarded_args, None);
                return Some(ExitCode::FAILURE);
            }
        }
    } else {
        false
    };

    let service_exe = crate::service::installed_service_exe_path();
    let service_exe_safe = service_exe
        .parent()
        .is_some_and(is_safe_non_reparse_dir)
        && is_safe_non_reparse_file(&service_exe);
    let target_is_service_exe = fs::canonicalize(&target_exe)
        .ok()
        .zip(fs::canonicalize(&service_exe).ok())
        .is_some_and(|(a, b)| a == b);

    // When `VeloxService` is installed, updating `C:\Program Files\Velox\Velox.exe` is mandatory
    // so the SYSTEM service never stays stuck on an older version even if invoked from Desktop.
    let (primary_ok, relaunch_exe) = if stopped_service && !target_is_service_exe && service_exe_safe
    {
        let svc_swap =
            apply_staged_binary_atomically(&my_exe, &service_exe, Duration::from_millis(200));
        if svc_swap.is_ok() {
            let _ = apply_staged_binary_atomically(&my_exe, &target_exe, Duration::from_millis(200));
            (true, service_exe.as_path())
        } else {
            (false, service_exe.as_path())
        }
    } else {
        let swap_ok =
            apply_staged_binary_atomically(&my_exe, &target_exe, Duration::from_millis(200))
                .is_ok();
        let chosen = if stopped_service && service_exe_safe {
            service_exe.as_path()
        } else {
            target_exe.as_path()
        };
        (swap_ok, chosen)
    };

    let mut service_restart_ok = true;
    if stopped_service {
        if let Err(err) = crate::service::start_velox_service(Duration::from_secs(10)) {
            tracing::error!(error = %err, "start_velox_service failed after --apply-update");
            service_restart_ok = false;
        }
        // `VeloxService` now runs in on-demand standby until the relaunched `Velox.exe` UI opens
        // and acquires `Global\VeloxUiActive`, so relaunch immediately without blocking 10s.
    }

    let cleanup_arg =
        is_safe_staged_cleanup_path(&my_exe, relaunch_exe).then_some(my_exe.as_path());
    if cleanup_arg.is_none() && is_staged_exe_name(&my_exe) {
        // One-time transition fallback (e.g. upgrading v0.7.0 from Desktop into Program Files):
        // schedule removal of the legacy Desktop `Velox-staged.exe` on next reboot.
        schedule_delete_on_reboot_best_effort(&my_exe);
    }
    if primary_ok && service_restart_ok {
        if spawn_relaunched_target(relaunch_exe, &forwarded_args, cleanup_arg) {
            Some(ExitCode::SUCCESS)
        } else {
            Some(ExitCode::FAILURE)
        }
    } else {
        // Relaunch the executable with preserved CLI args so a remote host never stays offline.
        let _ = spawn_relaunched_target(relaunch_exe, &forwarded_args, cleanup_arg);
        Some(ExitCode::FAILURE)
    }
}

fn is_safe_staged_cleanup_path_with(
    staged: &Path,
    current_exe: &Path,
    fallback_dir: Option<&Path>,
) -> bool {
    // Reject UNC paths immediately before touching the filesystem (prevents outbound SMB/NTLM).
    if matches!(
        staged.components().next(),
        Some(std::path::Component::Prefix(p))
            if matches!(p.kind(), std::path::Prefix::UNC(..) | std::path::Prefix::VerbatimUNC(..))
    ) {
        return false;
    }
    is_staged_exe_name(staged)
        && (canonical_parents_match(staged, current_exe)
            || is_in_canonical_dir(staged, fallback_dir)
            || is_in_users_local_appdata_velox_dir(staged))
}

fn is_safe_staged_cleanup_path(staged: &Path, current_exe: &Path) -> bool {
    let fallback_dir = local_appdata_velox_dir();
    is_safe_staged_cleanup_path_with(staged, current_exe, fallback_dir.as_deref())
}

/// Best-effort anti-reparse cleanup of `%LOCALAPPDATA%\Velox\Velox-Setup-update.exe` after a
/// silent Inno Setup self-update completes. If the old installer is still exiting, removal fails
/// silently and will retry on the next launch.
fn cleanup_staged_installer_best_effort(current_exe: &Path) {
    let Some(velox_dir) = local_appdata_velox_dir() else {
        return;
    };
    if !is_safe_non_reparse_dir(&velox_dir) {
        return;
    }
    let candidate = velox_dir.join(STAGED_INSTALLER_FILENAME);
    if !is_safe_non_reparse_file(&candidate) {
        return;
    }
    let (Ok(canon_cand), Ok(canon_cur)) =
        (fs::canonicalize(&candidate), fs::canonicalize(current_exe))
    else {
        return;
    };
    if canon_cand == canon_cur {
        return;
    }
    let _ = fs::remove_file(&candidate);
}

/// Removes the temporary `Velox-staged.exe` file in the current executable's directory when
/// launched with `--cleanup-staged <path>`, and performs best-effort cleanup of any leftover
/// `%LOCALAPPDATA%\Velox\Velox-Setup-update.exe`.
pub fn cleanup_staged_updater_if_requested(args: &[OsString]) {
    let Ok(current_exe) = std::env::current_exe() else {
        return;
    };
    cleanup_staged_installer_best_effort(&current_exe);
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg.to_str() == Some("--cleanup-staged") {
            let Some(path_os) = iter.next() else {
                break;
            };
            let staged = PathBuf::from(path_os);
            if !is_safe_staged_cleanup_path(&staged, &current_exe) {
                break;
            }
            for attempt in 0..15 {
                match fs::remove_file(&staged) {
                    Ok(()) => break,
                    Err(err) if err.kind() == ErrorKind::NotFound => break,
                    Err(_) => {
                        if attempt < 14 {
                            std::thread::sleep(Duration::from_millis(100));
                        }
                    }
                }
            }
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_comparison_work() {
        assert_eq!(parse_semver("0.4.0"), Some((0, 4, 0)));
        assert_eq!(parse_semver("v0.4.0"), Some((0, 4, 0)));
        assert_eq!(parse_semver("V1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_semver("0.4"), Some((0, 4, 0)));
        assert_eq!(parse_semver("v0.4.1-beta"), Some((0, 4, 1)));
        assert_eq!(parse_semver("0.5.0+build.42"), Some((0, 5, 0)));
        assert_eq!(parse_semver("  v2.10.3  "), Some((2, 10, 3)));

        assert_eq!(parse_semver(""), None);
        assert_eq!(parse_semver("v"), None);
        assert_eq!(parse_semver("1"), None);
        assert_eq!(parse_semver("1.2.3.4"), None);
        assert_eq!(parse_semver("0.4.x"), None);
        assert_eq!(parse_semver("-1.0.0"), None);

        assert!(is_newer_version("0.4.0", "0.4.1"));
        assert!(is_newer_version("0.4.0", "v0.5"));
        assert!(is_newer_version("0.4.0", "1.0.0-rc1"));
        assert!(!is_newer_version("0.4.0", "0.4.0"));
        assert!(!is_newer_version("0.4.0", "0.3.9"));
        assert!(!is_newer_version("0.4.0", "invalid"));
    }

    #[test]
    fn json_extractors_parse_manifest_and_github_releases_safely() {
        let sha = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let manifest = format!(
            r#"{{"version":"0.4.1","windows_url":"/velox-update/Velox.exe","windows_sha256":"{sha}","windows_size":2097152}}"#
        );
        assert_eq!(json_get_string(&manifest, "version").as_deref(), Some("0.4.1"));
        assert_eq!(
            json_get_string(&manifest, "windows_url").as_deref(),
            Some("/velox-update/Velox.exe")
        );
        assert_eq!(json_get_u64(&manifest, "windows_size"), Some(2_097_152));

        let peer_upd = parse_peer_manifest_update(
            &manifest,
            IpAddr::V4(std::net::Ipv4Addr::new(100, 64, 0, 10)),
            UPDATE_HTTP_PORT,
        )
        .expect("valid peer manifest");
        assert_eq!(peer_upd.version, "0.4.1");
        assert_eq!(
            peer_upd.download_url,
            "http://100.64.0.10:47987/velox-update/Velox.exe"
        );
        assert_eq!(peer_upd.sha256.as_deref(), Some(sha));
        assert_eq!(peer_upd.size, Some(2_097_152));
        assert!(!peer_upd.use_github_auth);
        assert!(!peer_upd.is_installer);

        // GitHub Releases JSON with nested author.url and legacy Velox.exe fallback (no Velox-Setup.exe).
        let gh_json = format!(
            r#"{{
              "url": "https://api.github.com/repos/cosminministeri/velox/releases/99",
              "tag_name": "v0.4.2",
              "name": "Velox \"v0.4.2\"\nRelease",
              "author": {{ "login": "velox-bot", "url": "https://api.github.com/users/velox-bot" }},
              "assets": [
                {{
                  "url": "https://api.github.com/repos/cosminministeri/velox/releases/assets/1",
                  "name": "Velox.exe.sha256",
                  "size": 76,
                  "browser_download_url": "https://github.com/cosminministeri/velox/releases/download/v0.4.2/Velox.exe.sha256"
                }},
                {{
                  "url": "https:\/\/api.github.com\/repos\/cosminministeri\/velox\/releases\/assets\/2",
                  "name": "Velox.exe",
                  "size": 3145728,
                  "digest": "sha256:{sha}",
                  "browser_download_url": "https://github.com/cosminministeri/velox/releases/download/v0.4.2/Velox.exe?a=1\u0026b=2"
                }}
              ]
            }}"#
        );

        let public_upd = parse_github_release_update(&gh_json, false)
            .expect("public github parse")
            .expect("asset found");
        assert_eq!(public_upd.version, "v0.4.2");
        assert_eq!(
            public_upd.download_url,
            "https://github.com/cosminministeri/velox/releases/download/v0.4.2/Velox.exe?a=1&b=2"
        );
        assert_eq!(public_upd.sha256.as_deref(), Some(sha));
        assert_eq!(public_upd.size, Some(3_145_728));
        assert!(!public_upd.use_github_auth);
        assert!(!public_upd.is_installer);

        let private_upd = parse_github_release_update(&gh_json, true)
            .expect("private github parse")
            .expect("asset found");
        assert_eq!(
            private_upd.download_url,
            "https://api.github.com/repos/cosminministeri/velox/releases/assets/2"
        );
        assert!(private_upd.use_github_auth);
        assert!(!private_upd.is_installer);

        // GitHub Releases JSON containing both Velox.exe (first) and Velox-Setup.exe (second):
        // must prefer Velox-Setup.exe with `is_installer = true`.
        let setup_sha = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
        let gh_setup_json = format!(
            r#"{{
              "tag_name": "v0.10.0",
              "assets": [
                {{
                  "url": "https://api.github.com/repos/cosminministeri/velox/releases/assets/10",
                  "name": "Velox.exe",
                  "size": 12000000,
                  "digest": "sha256:{sha}",
                  "browser_download_url": "https://github.com/cosminministeri/velox/releases/download/v0.10.0/Velox.exe"
                }},
                {{
                  "url": "https://api.github.com/repos/cosminministeri/velox/releases/assets/11",
                  "name": "Velox-Setup.exe",
                  "size": 6500000,
                  "digest": "sha256:{setup_sha}",
                  "browser_download_url": "https://github.com/cosminministeri/velox/releases/download/v0.10.0/Velox-Setup.exe"
                }}
              ]
            }}"#
        );
        let setup_public = parse_github_release_update(&gh_setup_json, false)
            .expect("public setup parse")
            .expect("setup asset found");
        assert_eq!(setup_public.version, "v0.10.0");
        assert_eq!(
            setup_public.download_url,
            "https://github.com/cosminministeri/velox/releases/download/v0.10.0/Velox-Setup.exe"
        );
        assert_eq!(setup_public.sha256.as_deref(), Some(setup_sha));
        assert_eq!(setup_public.size, Some(6_500_000));
        assert!(!setup_public.use_github_auth);
        assert!(setup_public.is_installer);

        let setup_private = parse_github_release_update(&gh_setup_json, true)
            .expect("private setup parse")
            .expect("setup asset found");
        assert_eq!(
            setup_private.download_url,
            "https://api.github.com/repos/cosminministeri/velox/releases/assets/11"
        );
        assert!(setup_private.use_github_auth);
        assert!(setup_private.is_installer);

        // Malformed GitHub digest must fail closed instead of silently degrading to None.
        let bad_digest_json = r#"{
          "tag_name": "v0.10.1",
          "assets": [
            {
              "name": "Velox-Setup.exe",
              "size": 6500000,
              "digest": "sha256:not-a-valid-hex-digest",
              "browser_download_url": "https://github.com/cosminministeri/velox/releases/download/v0.10.1/Velox-Setup.exe"
            }
          ]
        }"#;
        assert!(parse_github_release_update(bad_digest_json, false).is_err());

        // Missing or malformed SHA-256 on an installer update must fail closed before network/disk I/O.
        let installer_missing_sha = AvailableUpdate {
            version: "v0.10.1".to_owned(),
            download_url: "https://github.com/cosminministeri/velox/releases/download/v0.10.1/Velox-Setup.exe".to_owned(),
            sha256: None,
            size: Some(6_500_000),
            source_label: "GitHub".to_owned(),
            use_github_auth: false,
            is_installer: true,
        };
        let err_missing_sha = download_and_launch_updater(&installer_missing_sha, Path::new("."))
            .expect_err("installer without SHA-256 must fail closed");
        assert!(err_missing_sha.contains("SHA-256 obbligatorio"));

        let installer_bad_sha = AvailableUpdate {
            sha256: Some("short-bad-hash".to_owned()),
            ..installer_missing_sha
        };
        let err_bad_sha = download_and_launch_updater(&installer_bad_sha, Path::new("."))
            .expect_err("installer with malformed SHA-256 must fail closed");
        assert!(err_bad_sha.contains("SHA-256 obbligatorio"));

        // Deeply nested JSON must fail safely without stack overflow.
        let deep = "[".repeat(128);
        assert_eq!(json_get_string(&deep, "version"), None);
    }

    #[test]
    fn parse_url_validates_schemes_hosts_ports_and_rejects_injection() {
        let https = parse_url("https://api.github.com/repos/a/b?x=1").expect("https");
        assert!(https.is_https);
        assert_eq!(https.host, "api.github.com");
        assert_eq!(https.port, 443);
        assert_eq!(https.path_and_query, "/repos/a/b?x=1");

        let peer = parse_url("http://100.64.0.10:47987/velox-update/Velox.exe").expect("peer");
        assert!(!peer.is_https);
        assert_eq!(peer.host, "100.64.0.10");
        assert_eq!(peer.port, 47987);
        assert_eq!(peer.path_and_query, "/velox-update/Velox.exe");

        let ipv6 = parse_url("http://[fd7a:115c:a1e0::1]:47987/velox-update/manifest.json")
            .expect("ipv6");
        assert_eq!(ipv6.host, "fd7a:115c:a1e0::1");
        assert_eq!(ipv6.port, 47987);

        let https_upper = parse_url("HTTPS://api.github.com/repos/a/b").expect("HTTPS uppercase");
        assert!(https_upper.is_https);
        assert_eq!(https_upper.host, "api.github.com");
        assert_eq!(https_upper.port, 443);

        assert!(parse_url("file:///C:/Windows/win.ini").is_err());
        assert!(parse_url("https://user:pass@api.github.com/x").is_err());
        assert!(parse_url("https://api.github.com/x\r\nX-Inject: 1").is_err());
        assert!(parse_url("http://100.64.0.10:0/x").is_err());
        // Non-ASCII multibyte UTF-8 straddling byte indices 7 and 8 must never panic.
        assert!(!starts_with_https_ignore_ascii_case("aaaaaaa€"));
        assert!(!starts_with_http_ignore_ascii_case("aaaaa€€"));
        assert!(parse_url("aaaaaaa€://example.com").is_err());
        assert!(parse_url("aaaaa€€://example.com").is_err());
    }

    #[test]
    fn peer_manifest_enforces_relative_velox_path_and_mandatory_sha256() {
        let peer_ip = IpAddr::V4(std::net::Ipv4Addr::new(100, 64, 0, 10));
        let sha = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

        // Accepts sha256: prefix and relative /velox-update/ path.
        let prefixed = format!(
            r#"{{"version":"0.4.1","windows_url":"/velox-update/Velox.exe","windows_sha256":"sha256:{sha}","windows_size":2097152}}"#
        );
        let parsed = parse_peer_manifest_update(&prefixed, peer_ip, UPDATE_HTTP_PORT)
            .expect("prefixed sha256 valid");
        assert_eq!(parsed.sha256.as_deref(), Some(sha));

        // Missing or malformed windows_sha256 must be rejected.
        let missing_sha =
            r#"{"version":"0.4.1","windows_url":"/velox-update/Velox.exe","windows_size":2097152}"#;
        assert!(parse_peer_manifest_update(missing_sha, peer_ip, UPDATE_HTTP_PORT).is_none());
        let bad_sha = r#"{"version":"0.4.1","windows_url":"/velox-update/Velox.exe","windows_sha256":"deadbeef"}"#;
        assert!(parse_peer_manifest_update(bad_sha, peer_ip, UPDATE_HTTP_PORT).is_none());

        // Cross-host URLs, traversal, query, fragment, whitespace, and control chars must be rejected.
        for bad_url in [
            "http://100.64.0.10:47987/velox-update/Velox.exe",
            "https://evil.example/Velox.exe",
            "/other/Velox.exe",
            "/velox-update/",
            "/velox-update/../Velox.exe",
            "/velox-update/Velox.exe?x=1",
            "/velox-update/Velox.exe#frag",
            "/velox-update/Velox .exe",
            "/velox-update/sub\\Velox.exe",
        ] {
            let m = format!(
                r#"{{"version":"0.4.1","windows_url":"{}","windows_sha256":"{sha}"}}"#,
                escape_json_str(bad_url)
            );
            assert!(
                parse_peer_manifest_update(&m, peer_ip, UPDATE_HTTP_PORT).is_none(),
                "expected bad windows_url '{bad_url}' to be rejected"
            );
        }
    }

    #[test]
    fn http_request_head_enforces_terminator_size_and_slowloris_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");

        // 1. Incomplete header closed at EOF must be rejected.
        let client_eof = std::thread::spawn(move || {
            let mut s = TcpStream::connect(addr).expect("connect eof");
            let _ = s.write_all(b"GET /velox-update/manifest.json HTTP/1.1\r\nHost: x");
            let _ = s.flush();
        });
        let (mut srv_eof, _) = listener.accept().expect("accept eof");
        assert!(read_http_request_head_with_timeout(&mut srv_eof, Duration::from_secs(1)).is_none());
        let _ = client_eof.join();

        // 2. Slowloris trickle past cumulative deadline must be rejected promptly.
        let client_slow = std::thread::spawn(move || {
            let mut s = TcpStream::connect(addr).expect("connect slow");
            for b in b"GET /velox-update/manifest.json HTTP/1.1\r\nHost: slow\r\n" {
                if s.write_all(&[*b]).is_err() {
                    break;
                }
                let _ = s.flush();
                std::thread::sleep(Duration::from_millis(25));
            }
        });
        let (mut srv_slow, _) = listener.accept().expect("accept slow");
        let t0 = Instant::now();
        assert!(
            read_http_request_head_with_timeout(&mut srv_slow, Duration::from_millis(120))
                .is_none()
        );
        assert!(t0.elapsed() < Duration::from_secs(1));
        let _ = client_slow.join();

        // 3. Oversized request without terminator must be rejected.
        let client_big = std::thread::spawn(move || {
            let mut s = TcpStream::connect(addr).expect("connect big");
            let junk = vec![b'A'; MAX_HTTP_REQUEST_BYTES + 256];
            let _ = s.write_all(&junk);
        });
        let (mut srv_big, _) = listener.accept().expect("accept big");
        assert!(read_http_request_head_with_timeout(&mut srv_big, Duration::from_secs(1)).is_none());
        let _ = client_big.join();
    }

    #[test]
    fn peer_update_server_roundtrip_and_strict_routing() {
        let base_dir = std::env::temp_dir().join(format!(
            "velox-updater-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let updates_dir = base_dir.join("updates");
        fs::create_dir_all(&updates_dir).expect("create updates dir");

        let fake_exe = base_dir.join("Velox-fake.exe");
        let mut fake_exe_bytes = vec![0x55u8; (MIN_UPDATE_EXE_BYTES as usize) + 128];
        fake_exe_bytes[0] = b'M';
        fake_exe_bytes[1] = b'Z';
        fs::write(&fake_exe, &fake_exe_bytes).expect("write fake exe");
        let expected_exe_sha = encode_hex_lower(&Sha256::digest(&fake_exe_bytes));

        let shutdown = Arc::new(AtomicBool::new(false));
        let handle = start_update_server_inner(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            updates_dir.clone(),
            Arc::clone(&shutdown),
            Some(fake_exe.clone()),
        )
        .expect("bind loopback update server");
        let addr = handle.local_addr();

        // 1. Dynamic manifest without APK.
        let mut manifest_bytes = Vec::new();
        http_peer_get_to_sink(
            addr,
            "/velox-update/manifest.json",
            Duration::from_secs(2),
            Duration::from_secs(2),
            MAX_MANIFEST_BYTES as u64,
            |c| {
                manifest_bytes.extend_from_slice(c);
                Ok(())
            },
        )
        .expect("fetch dynamic manifest");
        let manifest_str = String::from_utf8(manifest_bytes).expect("utf-8 manifest");
        assert_eq!(json_get_string(&manifest_str, "version").as_deref(), Some(APP_VERSION));
        assert_eq!(
            json_get_string(&manifest_str, "windows_sha256").as_deref(),
            Some(expected_exe_sha.as_str())
        );
        assert_eq!(
            json_get_u64(&manifest_str, "windows_size"),
            Some(fake_exe_bytes.len() as u64)
        );
        assert_eq!(json_get_string(&manifest_str, "android_url"), None);

        // 2. Binary streaming matches exact bytes.
        let mut dl_exe = Vec::new();
        http_peer_get_to_sink(
            addr,
            "/velox-update/Velox.exe",
            Duration::from_secs(2),
            Duration::from_secs(5),
            MAX_UPDATE_EXE_BYTES,
            |c| {
                dl_exe.extend_from_slice(c);
                Ok(())
            },
        )
        .expect("download Velox.exe");
        assert_eq!(dl_exe, fake_exe_bytes);

        // 3a. Adding Velox-Android.apk WITHOUT android_meta.json must OMIT all android_* fields
        //     from manifest.json so stale APKs are never disguised as APP_VERSION.
        let apk_bytes = b"PK\x03\x04dummy-velox-apk-payload";
        let apk_sha256 = encode_hex_lower(&Sha256::digest(apk_bytes));
        fs::write(updates_dir.join("Velox-Android.apk"), apk_bytes).expect("write fake apk");
        let mut manifest_no_meta = Vec::new();
        http_peer_get_to_sink(
            addr,
            "/velox-update/manifest.json",
            Duration::from_secs(2),
            Duration::from_secs(2),
            MAX_MANIFEST_BYTES as u64,
            |c| {
                manifest_no_meta.extend_from_slice(c);
                Ok(())
            },
        )
        .expect("fetch manifest without android_meta");
        let manifest_no_meta_str = String::from_utf8(manifest_no_meta).expect("utf-8");
        assert_eq!(json_get_string(&manifest_no_meta_str, "android_url"), None);
        assert_eq!(json_get_string(&manifest_no_meta_str, "android_version"), None);
        assert_eq!(json_get_u64(&manifest_no_meta_str, "android_version_code"), None);
        assert_eq!(json_get_string(&manifest_no_meta_str, "android_sha256"), None);
        assert_eq!(json_get_u64(&manifest_no_meta_str, "android_size"), None);

        // 3b. Writing android_meta.json with a MISMATCHED SHA-256 must ALSO omit android_* fields.
        write_staged_android_meta(&updates_dir, APP_VERSION, DEFAULT_ANDROID_VERSION_CODE, &"0".repeat(64))
            .expect("write mismatched android_meta");
        let mut manifest_bad_sha = Vec::new();
        http_peer_get_to_sink(
            addr,
            "/velox-update/manifest.json",
            Duration::from_secs(2),
            Duration::from_secs(2),
            MAX_MANIFEST_BYTES as u64,
            |c| {
                manifest_bad_sha.extend_from_slice(c);
                Ok(())
            },
        )
        .expect("fetch manifest with mismatched android_meta");
        let manifest_bad_sha_str = String::from_utf8(manifest_bad_sha).expect("utf-8");
        assert_eq!(json_get_string(&manifest_bad_sha_str, "android_url"), None);
        assert_eq!(json_get_string(&manifest_bad_sha_str, "android_version"), None);
        assert_eq!(json_get_u64(&manifest_bad_sha_str, "android_version_code"), None);

        // 3c. Writing android_meta.json with matching SHA-256 exposes the meta's exact version
        //     and version_code (NOT blindly APP_VERSION) and serves the APK.
        write_staged_android_meta(&updates_dir, "0.16.4", 22, &apk_sha256.to_ascii_uppercase())
            .expect("write matching android_meta");
        let mut manifest_with_apk = Vec::new();
        http_peer_get_to_sink(
            addr,
            "/velox-update/manifest.json",
            Duration::from_secs(2),
            Duration::from_secs(2),
            MAX_MANIFEST_BYTES as u64,
            |c| {
                manifest_with_apk.extend_from_slice(c);
                Ok(())
            },
        )
        .expect("fetch manifest with valid android_meta");
        let manifest_apk_str = String::from_utf8(manifest_with_apk).expect("utf-8");
        assert_eq!(
            json_get_string(&manifest_apk_str, "android_version").as_deref(),
            Some("0.16.4")
        );
        assert_eq!(
            json_get_u64(&manifest_apk_str, "android_version_code"),
            Some(22)
        );
        assert_eq!(
            json_get_string(&manifest_apk_str, "android_url").as_deref(),
            Some("/velox-update/Velox-Android.apk")
        );
        assert_eq!(
            json_get_string(&manifest_apk_str, "android_sha256").as_deref(),
            Some(apk_sha256.as_str())
        );
        assert_eq!(
            json_get_u64(&manifest_apk_str, "android_size"),
            Some(apk_bytes.len() as u64)
        );

        // Validation guards on write_staged_android_meta reject bad version, version_code=0, bad sha.
        assert!(write_staged_android_meta(&updates_dir, "not-semver", DEFAULT_ANDROID_VERSION_CODE, &apk_sha256).is_err());
        assert!(write_staged_android_meta(&updates_dir, APP_VERSION, 0, &apk_sha256).is_err());
        assert!(write_staged_android_meta(&updates_dir, APP_VERSION, DEFAULT_ANDROID_VERSION_CODE, "short-sha").is_err());

        let mut dl_apk = Vec::new();
        http_peer_get_to_sink(
            addr,
            "/velox-update/Velox-Android.apk",
            Duration::from_secs(2),
            Duration::from_secs(2),
            1024 * 1024,
            |c| {
                dl_apk.extend_from_slice(c);
                Ok(())
            },
        )
        .expect("download apk");
        assert_eq!(dl_apk, apk_bytes);

        // 4. Path traversal and unknown routes return 404.
        let err_trav = http_peer_get_to_sink(
            addr,
            "/velox-update/../Velox-fake.exe",
            Duration::from_secs(2),
            Duration::from_secs(2),
            4096,
            |_| Ok(()),
        );
        assert!(err_trav.is_err());

        // 5. Static manifest.json override advertises newer version cleanly to check_peer_addr_for_update.
        let override_manifest = format!(
            r#"{{"version":"0.99.0","windows_url":"/velox-update/Velox.exe","windows_sha256":"{expected_exe_sha}","windows_size":{}}}"#,
            fake_exe_bytes.len()
        );
        fs::write(updates_dir.join("manifest.json"), override_manifest).expect("write override");
        let detected = check_peer_addr_for_update(addr).expect("check loopback peer");
        assert_eq!(detected.version, "0.99.0");
        assert!(!detected.is_installer);
        assert!(is_newer_version(APP_VERSION, &detected.version));

        // 6. Major version installer manifest over Tailscale/loopback peer sets is_installer=true.
        let major_manifest = format!(
            r#"{{"version":"1.0.0","windows_url":"/velox-update/Velox-Setup.exe","windows_sha256":"{expected_exe_sha}","windows_size":{}}}"#,
            fake_exe_bytes.len()
        );
        fs::write(updates_dir.join("manifest.json"), major_manifest).expect("write major override");
        let major_upd = check_peer_addr_for_update(addr).expect("check major peer");
        assert_eq!(major_upd.version, "1.0.0");
        assert!(major_upd.is_installer);
        assert!(is_major_update(APP_VERSION, &major_upd.version));
        assert!(!is_major_update(APP_VERSION, APP_VERSION));

        // 6b. Dropping a stale updates/Velox.exe MUST NOT hijack manifest/binary serving when
        //     the running executable (`override_current_exe`) is readable.
        let _ = fs::remove_file(updates_dir.join("manifest.json"));
        let mut stale_exe_bytes = vec![0x99u8; (MIN_UPDATE_EXE_BYTES as usize) + 64];
        stale_exe_bytes[0] = b'M';
        stale_exe_bytes[1] = b'Z';
        fs::write(updates_dir.join("Velox.exe"), &stale_exe_bytes).expect("write stale exe");
        let mut manifest_after_stale = Vec::new();
        http_peer_get_to_sink(
            addr,
            "/velox-update/manifest.json",
            Duration::from_secs(2),
            Duration::from_secs(2),
            MAX_MANIFEST_BYTES as u64,
            |c| {
                manifest_after_stale.extend_from_slice(c);
                Ok(())
            },
        )
        .expect("fetch manifest despite stale updates/Velox.exe");
        let manifest_after_stale_str =
            String::from_utf8(manifest_after_stale).expect("utf-8 manifest");
        assert_eq!(
            json_get_string(&manifest_after_stale_str, "windows_sha256").as_deref(),
            Some(expected_exe_sha.as_str()),
            "P2P manifest must serve running exe digest, never stale updates/Velox.exe"
        );
        let mut dl_after_stale = Vec::new();
        http_peer_get_to_sink(
            addr,
            "/velox-update/Velox.exe",
            Duration::from_secs(2),
            Duration::from_secs(5),
            MAX_UPDATE_EXE_BYTES,
            |c| {
                dl_after_stale.extend_from_slice(c);
                Ok(())
            },
        )
        .expect("download Velox.exe despite stale copy");
        assert_eq!(
            dl_after_stale, fake_exe_bytes,
            "P2P download must serve running exe bytes, never stale updates/Velox.exe"
        );

        // 7. Local location classifier keeps private/Tailscale IPs strictly offline.
        assert_eq!(
            resolve_client_location_local("192.168.1.50".parse().unwrap()).as_deref(),
            Some("Rete locale (LAN)")
        );
        assert_eq!(
            resolve_client_location_local("100.64.0.10".parse().unwrap()).as_deref(),
            Some("Rete privata Tailscale")
        );
        assert_eq!(
            resolve_client_location_local("8.8.8.8".parse().unwrap()),
            None
        );

        handle.stop();
        let _ = fs::remove_dir_all(&base_dir);
    }

    #[test]
    fn resolve_windows_serve_binary_prefers_running_exe_over_stale_updates_copy() {
        let base_dir = std::env::temp_dir().join(format!(
            "velox-resolve-bin-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let updates_dir = base_dir.join("updates");
        fs::create_dir_all(&updates_dir).expect("create updates dir");

        let running_exe = base_dir.join("Velox-running.exe");
        let stale_updates_exe = updates_dir.join("Velox.exe");
        fs::write(&running_exe, b"MZ-running-0.18.0").expect("write running exe");
        fs::write(&stale_updates_exe, b"MZ-stale-0.16.0").expect("write stale exe");

        // Running executable MUST always win over stale updates/Velox.exe.
        let resolved = resolve_windows_serve_binary(&updates_dir, Some(&running_exe))
            .expect("resolve running exe");
        assert_eq!(resolved, (running_exe.clone(), false));

        // Only when running exe is unavailable does updates/Velox.exe act as last-resort fallback.
        let missing_exe = base_dir.join("nonexistent.exe");
        let fallback = resolve_windows_serve_binary(&updates_dir, Some(&missing_exe))
            .expect("fallback to staged updates/Velox.exe");
        assert_eq!(fallback, (stale_updates_exe, true));

        let _ = fs::remove_dir_all(&base_dir);
    }

    #[test]
    fn apply_update_cli_ignores_normal_args_and_validates_target() {
        assert_eq!(run_apply_update_cli(&[]), None);
        assert_eq!(run_apply_update_cli(&[OsString::from("--serve")]), None);
        assert_eq!(
            run_apply_update_cli(&[
                OsString::from("--apply-update"),
                OsString::from("999999"),
                OsString::from("C:\\Temp\\not_an_exe.txt"),
            ]),
            Some(ExitCode::FAILURE)
        );
        assert_eq!(
            run_apply_update_cli(&[
                OsString::from("--apply-update"),
                OsString::from("0"),
                OsString::from("C:\\Temp\\Velox.exe"),
            ]),
            Some(ExitCode::FAILURE)
        );
    }

    #[test]
    fn apply_update_validates_paths_forwards_args_and_replaces_atomically() {
        let base_dir = std::env::temp_dir().join(format!(
            "velox-apply-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let other_dir = base_dir.join("other");
        fs::create_dir_all(&other_dir).expect("create dirs");

        let staged = base_dir.join("Velox-staged.exe");
        let target_velox = base_dir.join("Velox.exe");
        let target_host = base_dir.join("velox-host.exe");
        let target_bad = base_dir.join("notepad.exe");
        let other_staged = other_dir.join("Velox-staged.exe");
        let wrong_staged = base_dir.join("Other.exe");

        fs::write(&staged, b"MZ-new-velox-v0.4.1").expect("write staged");
        fs::write(&target_velox, b"MZ-old-velox-v0.4.0").expect("write target velox");
        fs::write(&target_bad, b"MZ-notepad").expect("write bad target");
        fs::write(&other_staged, b"MZ-other-dir").expect("write other staged");
        fs::write(&wrong_staged, b"MZ-wrong-name").expect("write wrong staged");

        // Same dir + Velox-staged.exe + existing Velox.exe => valid.
        assert!(validate_apply_update_paths(&staged, &target_velox));
        // Nonexistent target => rejected.
        assert!(!validate_apply_update_paths(&staged, &target_host));
        // Existing velox-host.exe in same dir => valid.
        fs::write(&target_host, b"MZ-old-host").expect("write target host");
        assert!(validate_apply_update_paths(&staged, &target_host));
        // Disallowed target filename => rejected.
        assert!(!validate_apply_update_paths(&staged, &target_bad));
        // Wrong staged filename => rejected.
        assert!(!validate_apply_update_paths(&wrong_staged, &target_velox));
        // Different parent dir => rejected when non-elevated or outside fallback dir.
        assert!(!validate_apply_update_paths_with(
            &other_staged,
            &target_velox,
            false,
            Some(&other_dir)
        ));
        // Elevated process with staged file in allowed %LOCALAPPDATA%\Velox fallback dir => valid.
        assert!(validate_apply_update_paths_with(
            &other_staged,
            &target_velox,
            true,
            Some(&other_dir)
        ));
        // Even when elevated, an arbitrary unrelated dir is still rejected.
        assert!(!validate_apply_update_paths_with(
            &other_staged,
            &target_velox,
            true,
            None
        ));

        // Cleanup dir check: same parent dir or %LOCALAPPDATA%\Velox fallback dir only.
        assert!(is_safe_staged_cleanup_path(&staged, &target_velox));
        assert!(is_safe_staged_cleanup_path_with(
            &other_staged,
            &target_velox,
            Some(&other_dir)
        ));
        assert!(!is_safe_staged_cleanup_path_with(
            &other_staged,
            &target_velox,
            None
        ));
        assert!(!is_safe_staged_cleanup_path(&wrong_staged, &target_velox));

        // Forwarded CLI args extraction, --service-restart flag, & stripping --cleanup-staged.
        let cli_args = vec![
            OsString::from("--apply-update"),
            OsString::from("1234"),
            OsString::from(target_velox.as_os_str()),
            OsString::from("--service-restart"),
            OsString::from("--"),
            OsString::from("--serve"),
            OsString::from("--port"),
            OsString::from("50000"),
            OsString::from("--cleanup-staged"),
            OsString::from("C:\\old\\Velox-staged.exe"),
            OsString::from("--no-audio"),
        ];
        assert!(has_service_restart_flag(&cli_args));
        assert_eq!(
            extract_forwarded_apply_args(&cli_args),
            vec![
                OsString::from("--serve"),
                OsString::from("--port"),
                OsString::from("50000"),
                OsString::from("--no-audio"),
            ]
        );
        // `--service-restart` appearing AFTER `--` must NOT be treated as an apply flag.
        let cli_without_restart = vec![
            OsString::from("--apply-update"),
            OsString::from("1234"),
            OsString::from(target_velox.as_os_str()),
            OsString::from("--"),
            OsString::from("--service-restart"),
        ];
        assert!(!has_service_restart_flag(&cli_without_restart));

        // Windows command-line quoting preserves paths with spaces cleanly.
        let quoted = join_windows_cmdline_args(&[
            OsString::from("--apply-update"),
            OsString::from("42"),
            OsString::from(r"C:\Program Files\Velox\Velox.exe"),
            OsString::from("--service-restart"),
        ]);
        assert_eq!(
            quoted,
            r#"--apply-update 42 "C:\Program Files\Velox\Velox.exe" --service-restart"#
        );

        // Non-reparse file & directory checks + UNC / external-drive rejection before I/O.
        assert!(is_safe_non_reparse_dir(&base_dir));
        assert!(is_safe_non_reparse_file(&staged));
        assert!(!is_safe_non_reparse_file(&base_dir));
        assert!(!is_safe_non_reparse_dir(&staged));
        assert!(!is_safe_non_reparse_file(&base_dir.join("missing.bin")));
        assert!(has_local_disk_prefix(
            Path::new(r"C:\Users\Alice\AppData\Local\Velox\Velox-staged.exe"),
            b'C'
        ));
        assert!(!has_local_disk_prefix(
            Path::new(r"E:\Users\Alice\AppData\Local\Velox\Velox-staged.exe"),
            b'C'
        ));
        assert!(!has_local_disk_prefix(
            Path::new(r"\\attacker\share\Users\Alice\AppData\Local\Velox\Velox-staged.exe"),
            b'C'
        ));
        assert!(!is_safe_staged_cleanup_path_with(
            Path::new(r"\\attacker\share\Users\Alice\AppData\Local\Velox\Velox-staged.exe"),
            &target_velox,
            None
        ));

        // Atomic backup + rename replacement succeeds and leaves no .bak/.new artifacts.
        apply_staged_binary_atomically(&staged, &target_velox, Duration::from_millis(10))
            .expect("atomic replacement");
        assert_eq!(
            fs::read(&target_velox).expect("read replaced"),
            b"MZ-new-velox-v0.4.1"
        );
        assert!(!base_dir.join("Velox.exe.bak").exists());
        assert!(!base_dir.join("Velox.exe.new").exists());

        let _ = fs::remove_dir_all(&base_dir);
    }

    #[test]
    fn cloud_latest_release_parser_enforces_strict_url_prefix_and_sha256() {
        let valid_sha = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
        let valid_json = format!(
            r#"{{
                "ok": true,
                "version": "0.22.0",
                "tag": "v0.22.0",
                "windows_url": "https://github.com/cosminministeri/velox/releases/download/v0.22.0/Velox-Setup.exe",
                "windows_sha256": "{valid_sha}",
                "windows_size": 5242880,
                "windows_is_installer": true
            }}"#
        );
        let parsed = parse_cloud_latest_release_update(&valid_json)
            .expect("valid cloud release must parse")
            .expect("windows update present");
        assert_eq!(parsed.version, "0.22.0");
        assert_eq!(parsed.sha256.as_deref(), Some(valid_sha));
        assert_eq!(parsed.size, Some(5_242_880));
        assert!(parsed.is_installer);
        assert!(!parsed.use_github_auth);
        assert_eq!(parsed.source_label, "Velox Cloud");

        // Reject untrusted download host/prefix.
        let evil_host = valid_json.replace(
            "https://github.com/cosminministeri/velox/releases/download/",
            "https://evil.example.com/velox/releases/download/",
        );
        assert!(parse_cloud_latest_release_update(&evil_host).is_err());

        // Reject path traversal inside allowed prefix.
        let traversal = valid_json.replace("v0.22.0/Velox-Setup.exe", "../evil/Velox-Setup.exe");
        assert!(parse_cloud_latest_release_update(&traversal).is_err());

        // Reject non-64-hex SHA-256.
        let bad_sha = valid_json.replace(valid_sha, "deadbeef");
        assert!(parse_cloud_latest_release_update(&bad_sha).is_err());

        // Reject ok != true.
        let not_ok = valid_json.replace("\"ok\": true", "\"ok\": false");
        assert!(parse_cloud_latest_release_update(&not_ok).is_err());

        // Android-only release (empty/whitespace windows_url) must return Ok(None), not Err.
        let android_only_empty = r#"{
            "ok": true,
            "version": "0.22.0",
            "tag": "v0.22.0",
            "windows_url": "",
            "android_url": "https://github.com/cosminministeri/velox/releases/download/v0.22.0/Velox-Android.apk"
        }"#;
        assert!(parse_cloud_latest_release_update(android_only_empty)
            .expect("empty windows_url must return Ok(None)")
            .is_none());

        let android_only_ws = android_only_empty.replace("\"windows_url\": \"\"", "\"windows_url\": \"   \"");
        assert!(parse_cloud_latest_release_update(&android_only_ws)
            .expect("whitespace windows_url must return Ok(None)")
            .is_none());
    }

    #[test]
    fn app_version_constants_match_v0_26_1_and_android_version_code_36() {
        assert_eq!(APP_VERSION, "0.26.1");
        assert_eq!(APP_VERSION_TAG, "v0.26.1");
        assert_eq!(DEFAULT_ANDROID_VERSION_CODE, 36);
        assert_eq!(USER_AGENT, "Velox-Updater/0.26.1");
    }
}
