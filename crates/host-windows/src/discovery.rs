use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use velox_core::friends::{format_user_tag, parse_user_tag};

use crate::tray::{discover_tailscale_status_peers, TailscalePeer};
use crate::{discover_local_lan_ips, discover_tailscale_ipv4};

/// UDP port for Velox LAN / Tailscale peer discovery probes.
pub const DISCOVERY_PORT: u16 = 47986;

/// Magic header required at the start of every discovery probe datagram.
pub const DISCOVERY_MAGIC: &[u8] = b"VLXDISC1";

/// Maximum response payload size (fits comfortably inside a single 1280B WireGuard/Tailscale UDP datagram).
const MAX_RESPONSE_BYTES: usize = 1150;

/// Minimum time between `tailscale status` refreshes.
const PEER_CACHE_TTL: Duration = Duration::from_secs(10);

/// Minimum interval between outbound discovery replies per source IP (anti-amplification).
const MIN_REPLY_INTERVAL: Duration = Duration::from_millis(50);

/// Maximum tracked source IPs for per-IP discovery rate limiting.
const MAX_RATE_LIMIT_IPS: usize = 256;

/// Socket read timeout so the responder thread observes `shutdown` promptly.
const SOCKET_READ_TIMEOUT: Duration = Duration::from_millis(250);

type PeerProvider = Box<dyn Fn(Option<&str>) -> Vec<TailscalePeer> + Send + 'static>;
type NetworkProvider = Box<dyn Fn() -> (String, Option<String>) + Send + 'static>;

/// Configuration for the Velox UDP peer discovery responder.
#[derive(Clone)]
pub struct DiscoveryConfig {
    pub host_name: String,
    pub velox_id: Option<String>,
    pub user_tag: Arc<RwLock<Option<String>>>,
    pub lan_ip: String,
    pub tailscale_ip: Option<String>,
    pub port: u16,
    pub shutdown: Arc<AtomicBool>,
}

/// Peer discovered on LAN / Tailscale matching a Parsec-style `Username#12345` tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredTagPeer {
    pub user_tag: String,
    pub host_name: String,
    pub velox_id: Option<String>,
    pub os: String,
    pub ip: String,
    pub lan_ip: Option<String>,
    pub port: u16,
}

/// Handle for the background UDP discovery responder thread.
pub struct DiscoveryHandle {
    #[cfg(test)]
    local_addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl DiscoveryHandle {
    #[cfg(test)]
    fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Signals the discovery responder to exit and joins its background thread.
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

impl Drop for DiscoveryHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn is_allowed_ipv4(v4: Ipv4Addr) -> bool {
    let [a, b, _, _] = v4.octets();
    v4.is_loopback() || v4.is_private() || (a == 100 && (b & 0xC0) == 64)
}

fn is_tailscale_or_loopback_ipv4(v4: Ipv4Addr) -> bool {
    let [a, b, _, _] = v4.octets();
    v4.is_loopback() || (a == 100 && (b & 0xC0) == 64)
}

/// Returns `true` only for Tailscale CGNAT (`100.64.0.0/10`) and loopback sources that are
/// authorized to receive the full Tailnet peer inventory (preventing LAN/Public Wi-Fi disclosure).
pub fn is_tailscale_or_loopback_source(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_tailscale_or_loopback_ipv4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_tailscale_or_loopback_ipv4(mapped);
            }
            v6.is_loopback()
        }
    }
}

/// Returns `true` only for local/private/Tailscale sources and rejects all public Internet IPs.
///
/// Allowed ranges:
/// - IPv4 loopback (`127.0.0.0/8`)
/// - IPv4 RFC1918 LAN (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`)
/// - IPv4 Tailscale CGNAT (`100.64.0.0/10`)
/// - IPv6 loopback (`::1`), ULA (`fc00::/7`), link-local (`fe80::/10`), and IPv4-mapped allowed IPv4
pub fn is_allowed_discovery_source(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_allowed_ipv4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_allowed_ipv4(mapped);
            }
            let seg0 = v6.segments()[0];
            v6.is_loopback()
                || (seg0 & 0xFE00) == 0xFC00
                || (seg0 & 0xFFC0) == 0xFE80
        }
    }
}

fn truncate_utf8(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => &s[..byte_idx],
        None => s,
    }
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

/// Builds a compact, deterministic, syntactically valid JSON discovery response guaranteed to fit
/// within `MAX_RESPONSE_BYTES` (never contains PIN, access key, or certificate data).
#[allow(dead_code)]
pub fn build_discovery_response_json(
    host_name: &str,
    lan_ip: &str,
    tailscale_ip: Option<&str>,
    port: u16,
    peers: &[TailscalePeer],
) -> Vec<u8> {
    build_discovery_response_json_with_velox_id(
        host_name,
        None,
        None,
        lan_ip,
        tailscale_ip,
        port,
        peers,
    )
}

/// Builds a compact discovery JSON response optionally advertising this host's `velox_id`
/// and Parsec-style `user_tag` (`Username#12345`).
pub fn build_discovery_response_json_with_velox_id(
    host_name: &str,
    velox_id: Option<&str>,
    user_tag: Option<&str>,
    lan_ip: &str,
    tailscale_ip: Option<&str>,
    port: u16,
    peers: &[TailscalePeer],
) -> Vec<u8> {
    let clean_name = truncate_utf8(host_name.trim(), 64);
    let display_name = if clean_name.is_empty() {
        "velox-host"
    } else {
        clean_name
    };
    let clean_lan_ip = truncate_utf8(lan_ip.trim(), 64);
    let primary_ip = tailscale_ip
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_utf8(s, 64))
        .unwrap_or(clean_lan_ip);
    let clean_velox_id = velox_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_utf8(s, 64));
    let clean_user_tag = user_tag
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| parse_user_tag(s).map(|(u, c)| format_user_tag(&u, &c)));

    let mut json = String::with_capacity(MAX_RESPONSE_BYTES);
    let _ = write!(
        json,
        "{{\"v\":1,\"host\":{{\"name\":\"{}\",\"os\":\"windows\",\"ip\":\"{}\",\"lan_ip\":\"{}\",\"port\":{},\"online\":true,\"velox\":true,\"app_version\":\"{}\",\"update_port\":{}",
        escape_json_str(display_name),
        escape_json_str(primary_ip),
        escape_json_str(clean_lan_ip),
        port,
        escape_json_str(crate::updater::APP_VERSION),
        crate::updater::UPDATE_HTTP_PORT,
    );
    if let Some(vid) = clean_velox_id {
        let _ = write!(json, ",\"velox_id\":\"{}\"", escape_json_str(vid));
    }
    if let Some(ref tag) = clean_user_tag {
        let _ = write!(json, ",\"user_tag\":\"{}\"", escape_json_str(tag));
    }
    json.push_str("},\"peers\":[");

    const CLOSING: &str = "]}";
    for (appended, peer) in peers.iter().enumerate() {
        let mut entry = String::with_capacity(96);
        if appended > 0 {
            entry.push(',');
        }
        let _ = write!(
            entry,
            "{{\"name\":\"{}\",\"os\":\"{}\",\"ip\":\"{}\",\"online\":{}}}",
            escape_json_str(truncate_utf8(peer.name.trim(), 64)),
            escape_json_str(truncate_utf8(peer.os.trim(), 32)),
            escape_json_str(truncate_utf8(peer.ip.trim(), 64)),
            peer.online,
        );
        if json.len() + entry.len() + CLOSING.len() > MAX_RESPONSE_BYTES {
            break;
        }
        json.push_str(&entry);
    }

    json.push_str(CLOSING);
    json.into_bytes()
}

struct CachedPayloads {
    refreshed_at: Instant,
    user_tag: Option<String>,
    tailscale_payload: Vec<u8>,
    lan_payload: Vec<u8>,
}

// ---------------------------------------------------------------------------
// Minimal zero-dependency RFC 8259 discovery response parser & tag resolver
// ---------------------------------------------------------------------------

const MAX_DISCOVERY_JSON_DEPTH: usize = 8;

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

fn json_unescape(inner: &str) -> Option<String> {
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
        let esc = *bytes.get(i)?;
        i += 1;
        match esc {
            b'"' => out.push('"'),
            b'\\' => out.push('\\'),
            b'/' => out.push('/'),
            b'b' => out.push('\u{0008}'),
            b'f' => out.push('\u{000C}'),
            b'n' => out.push('\n'),
            b'r' => out.push('\r'),
            b't' => out.push('\t'),
            b'u' => {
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

fn scan_json_str(bytes: &[u8], pos: &mut usize) -> Option<(usize, usize)> {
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
            _ => *pos += 1,
        }
    }
    None
}

fn skip_json_val(bytes: &[u8], pos: &mut usize, depth: usize) -> Option<(usize, usize)> {
    if depth > MAX_DISCOVERY_JSON_DEPTH {
        return None;
    }
    skip_json_ws(bytes, pos);
    let start = *pos;
    match *bytes.get(*pos)? {
        b'"' => {
            let _ = scan_json_str(bytes, pos)?;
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
                let _ = scan_json_str(bytes, pos)?;
                skip_json_ws(bytes, pos);
                if bytes.get(*pos) != Some(&b':') {
                    return None;
                }
                *pos += 1;
                let _ = skip_json_val(bytes, pos, depth + 1)?;
                skip_json_ws(bytes, pos);
                match bytes.get(*pos) {
                    Some(&b',') => *pos += 1,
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
                let _ = skip_json_val(bytes, pos, depth + 1)?;
                skip_json_ws(bytes, pos);
                match bytes.get(*pos) {
                    Some(&b',') => *pos += 1,
                    Some(&b']') => {
                        *pos += 1;
                        return Some((start, *pos));
                    }
                    _ => return None,
                }
            }
        }
        b't' if bytes.get(*pos..*pos + 4) == Some(b"true") => {
            *pos += 4;
            Some((start, *pos))
        }
        b'f' if bytes.get(*pos..*pos + 5) == Some(b"false") => {
            *pos += 5;
            Some((start, *pos))
        }
        b'n' if bytes.get(*pos..*pos + 4) == Some(b"null") => {
            *pos += 4;
            Some((start, *pos))
        }
        b'-' | b'0'..=b'9' => {
            *pos += 1;
            while *pos < bytes.len()
                && matches!(bytes[*pos], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
            {
                *pos += 1;
            }
            Some((start, *pos))
        }
        _ => None,
    }
}

fn find_json_obj_field<'a>(obj: &'a str, target_key: &str) -> Option<&'a str> {
    let bytes = obj.as_bytes();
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
        let (ks, ke) = scan_json_str(bytes, &mut pos)?;
        let key = json_unescape(&obj[ks..ke])?;
        skip_json_ws(bytes, &mut pos);
        if bytes.get(pos) != Some(&b':') {
            return None;
        }
        pos += 1;
        let (vs, ve) = skip_json_val(bytes, &mut pos, 0)?;
        if key == target_key {
            return Some(&obj[vs..ve]);
        }
        skip_json_ws(bytes, &mut pos);
        match bytes.get(pos) {
            Some(&b',') => pos += 1,
            Some(&b'}') => return None,
            _ => return None,
        }
    }
}

fn extract_json_string(obj: &str, key: &str) -> Option<String> {
    let raw = find_json_obj_field(obj, key)?;
    let mut pos = 0;
    let (s, e) = scan_json_str(raw.as_bytes(), &mut pos)?;
    json_unescape(&raw[s..e])
}

fn extract_json_u16(obj: &str, key: &str) -> Option<u16> {
    let raw = find_json_obj_field(obj, key)?.trim();
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u16>().ok().filter(|&p| p > 0)
}

/// Parses a `VLXDISC1` JSON discovery reply and extracts the `host` descriptor if it carries
/// a valid Parsec-style `user_tag` (`Username#12345`).
pub fn parse_discovered_tag_peer_json(json: &str, fallback_ip: &str) -> Option<DiscoveredTagPeer> {
    let host_obj = find_json_obj_field(json, "host")?;
    let raw_tag = extract_json_string(host_obj, "user_tag")?;
    let (u, c) = parse_user_tag(&raw_tag)?;
    let user_tag = format_user_tag(&u, &c);

    let host_name = extract_json_string(host_obj, "name")
        .map(|s| s.trim().chars().filter(|c| !c.is_control()).take(64).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| u.clone());
    let velox_id = extract_json_string(host_obj, "velox_id")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control));
    let os = extract_json_string(host_obj, "os")
        .map(|s| s.trim().chars().filter(|c| !c.is_control()).take(32).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "windows".to_owned());
    let ip = extract_json_string(host_obj, "ip")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && !s.chars().any(|ch| ch.is_control() || ch.is_whitespace()))
        .unwrap_or_else(|| fallback_ip.trim().to_owned());
    let lan_ip = extract_json_string(host_obj, "lan_ip")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && !s.chars().any(|ch| ch.is_control() || ch.is_whitespace()))
        .or_else(|| {
            fallback_ip
                .trim()
                .parse::<Ipv4Addr>()
                .ok()
                .filter(|v4| v4.is_private())
                .map(|v4| v4.to_string())
        });
    let port = extract_json_u16(host_obj, "port").unwrap_or(velox_core::DEFAULT_PORT);

    if ip.is_empty() {
        return None;
    }

    Some(DiscoveredTagPeer {
        user_tag,
        host_name,
        velox_id,
        os,
        ip,
        lan_ip,
        port,
    })
}

/// Probes LAN broadcasts (`255.255.255.255:47986` + local `/24` subnet broadcasts) and all
/// provided Tailscale / known peer IPs (`:47986`) for up to ~1.8s to resolve a live peer by its
/// Parsec-style `Username#12345` tag (case-insensitive).
pub fn resolve_peer_by_user_tag_lan_ts(
    target_tag: &str,
    known_ips: &[String],
) -> Option<DiscoveredTagPeer> {
    let (u, c) = parse_user_tag(target_tag)?;
    let canonical_target = format_user_tag(&u, &c);

    let mut targets: Vec<SocketAddr> = Vec::with_capacity(known_ips.len() + 4);
    let mut seen: HashSet<SocketAddr> = HashSet::new();

    let global_bcast = SocketAddr::from((Ipv4Addr::BROADCAST, DISCOVERY_PORT));
    if seen.insert(global_bcast) {
        targets.push(global_bcast);
    }

    for lan_str in discover_local_lan_ips() {
        if let Ok(v4) = lan_str.trim().parse::<Ipv4Addr>() {
            let [a, b, c, _] = v4.octets();
            let subnet_bcast = SocketAddr::from((Ipv4Addr::new(a, b, c, 255), DISCOVERY_PORT));
            if seen.insert(subnet_bcast) {
                targets.push(subnet_bcast);
            }
        }
    }

    for raw_ip in known_ips {
        if let Ok(v4) = raw_ip.trim().parse::<Ipv4Addr>() {
            if !v4.is_unspecified() {
                let addr = SocketAddr::from((v4, DISCOVERY_PORT));
                if seen.insert(addr) {
                    targets.push(addr);
                }
            }
        }
    }

    resolve_peer_by_user_tag_on_targets(
        &canonical_target,
        &targets,
        Duration::from_millis(1800),
    )
}

fn resolve_peer_by_user_tag_on_targets(
    target_tag: &str,
    targets: &[SocketAddr],
    timeout: Duration,
) -> Option<DiscoveredTagPeer> {
    let socket = UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))).ok()?;
    let _ = socket.set_broadcast(true);
    let _ = socket.set_read_timeout(Some(Duration::from_millis(80)));

    for &target in targets {
        let _ = socket.send_to(DISCOVERY_MAGIC, target);
    }

    let start = Instant::now();
    let mut retry_stage: u8 = 0;
    let mut buf = [0u8; 2048];

    while start.elapsed() < timeout {
        let elapsed = start.elapsed();
        if (retry_stage == 0 && elapsed >= Duration::from_millis(260))
            || (retry_stage == 1 && elapsed >= Duration::from_millis(850))
        {
            retry_stage = if elapsed >= Duration::from_millis(850) {
                2
            } else {
                1
            };
            for &target in targets {
                let _ = socket.send_to(DISCOVERY_MAGIC, target);
            }
        }
        match socket.recv_from(&mut buf) {
            Ok((len, src)) => {
                if !is_allowed_discovery_source(src.ip()) {
                    continue;
                }
                let Ok(text) = std::str::from_utf8(&buf[..len]) else {
                    continue;
                };
                if let Some(mut peer) =
                    parse_discovered_tag_peer_json(text, &src.ip().to_string())
                {
                    if peer.user_tag.eq_ignore_ascii_case(target_tag) {
                        if peer.ip.is_empty() {
                            peer.ip = src.ip().to_string();
                        }
                        return Some(peer);
                    }
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                        | std::io::ErrorKind::ConnectionReset
                ) =>
            {
                continue;
            }
            Err(_) => break,
        }
    }

    None
}

/// Starts the background UDP discovery responder on `0.0.0.0:47986`.
///
/// Binding failure is non-fatal (logs a warning and returns `None`).
pub fn start_discovery_responder(config: DiscoveryConfig) -> Option<DiscoveryHandle> {
    let fallback_lan = config.lan_ip.clone();
    let fallback_ts = config.tailscale_ip.clone();
    let network_provider: NetworkProvider = Box::new(move || {
        let lan = discover_local_lan_ips()
            .into_iter()
            .next()
            .unwrap_or_else(|| fallback_lan.clone());
        let ts = discover_tailscale_ipv4().or_else(|| fallback_ts.clone());
        (lan, ts)
    });
    start_discovery_responder_inner(
        SocketAddr::from(([0, 0, 0, 0], DISCOVERY_PORT)),
        config,
        Box::new(discover_tailscale_status_peers),
        network_provider,
    )
}

fn start_discovery_responder_inner(
    bind_addr: SocketAddr,
    config: DiscoveryConfig,
    peer_provider: PeerProvider,
    network_provider: NetworkProvider,
) -> Option<DiscoveryHandle> {
    let socket = match UdpSocket::bind(bind_addr) {
        Ok(sock) => sock,
        Err(err) => {
            tracing::warn!(
                bind_addr = %bind_addr,
                error = %err,
                "Velox UDP discovery responder unavailable; continuing without discovery"
            );
            return None;
        }
    };

    if let Err(err) = socket.set_read_timeout(Some(SOCKET_READ_TIMEOUT)) {
        tracing::warn!(
            bind_addr = %bind_addr,
            error = %err,
            "failed to configure UDP discovery read timeout; continuing without discovery"
        );
        return None;
    }

    let local_addr = socket.local_addr().unwrap_or(bind_addr);
    let shutdown = Arc::clone(&config.shutdown);
    let shutdown_for_thread = Arc::clone(&shutdown);

    let thread = match std::thread::Builder::new()
        .name("velox-discovery".to_owned())
        .spawn(move || {
            tracing::info!(
                bind_addr = %local_addr,
                host_port = config.port,
                "Velox UDP discovery responder listening"
            );
            let mut buf = [0u8; 64];
            let mut last_reply_by_ip: HashMap<IpAddr, Instant> = HashMap::new();
            let mut cached: Option<CachedPayloads> = None;

            while !shutdown_for_thread.load(Ordering::Relaxed) {
                let (len, src) = match socket.recv_from(&mut buf) {
                    Ok(res) => res,
                    Err(err)
                        if matches!(
                            err.kind(),
                            std::io::ErrorKind::WouldBlock
                                | std::io::ErrorKind::TimedOut
                                | std::io::ErrorKind::Interrupted
                                | std::io::ErrorKind::ConnectionReset
                        ) =>
                    {
                        continue;
                    }
                    Err(err) => {
                        tracing::debug!(error = %err, "UDP discovery recv_from error");
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                };

                if !buf[..len].starts_with(DISCOVERY_MAGIC) {
                    continue;
                }
                if !is_allowed_discovery_source(src.ip()) {
                    continue;
                }

                let now = Instant::now();
                if last_reply_by_ip
                    .get(&src.ip())
                    .is_some_and(|prev| now.saturating_duration_since(*prev) < MIN_REPLY_INTERVAL)
                {
                    continue;
                }

                let live_user_tag = config.user_tag.read().ok().and_then(|g| g.clone());
                let refresh = cached.as_ref().is_none_or(|c| {
                    c.user_tag != live_user_tag
                        || now.saturating_duration_since(c.refreshed_at) >= PEER_CACHE_TTL
                });
                if refresh {
                    let (live_lan_ip, live_ts_ip) = network_provider();
                    let peers = peer_provider(live_ts_ip.as_deref());
                    let tailscale_payload = build_discovery_response_json_with_velox_id(
                        &config.host_name,
                        config.velox_id.as_deref(),
                        live_user_tag.as_deref(),
                        &live_lan_ip,
                        live_ts_ip.as_deref(),
                        config.port,
                        &peers,
                    );
                    // LAN queries receive only this host's endpoint (never full Tailnet inventory).
                    let lan_payload = build_discovery_response_json_with_velox_id(
                        &config.host_name,
                        config.velox_id.as_deref(),
                        live_user_tag.as_deref(),
                        &live_lan_ip,
                        live_ts_ip.as_deref(),
                        config.port,
                        &[],
                    );
                    cached = Some(CachedPayloads {
                        refreshed_at: Instant::now(),
                        user_tag: live_user_tag,
                        tailscale_payload,
                        lan_payload,
                    });
                }

                if shutdown_for_thread.load(Ordering::Relaxed) {
                    break;
                }

                if let Some(ref payloads) = cached {
                    if last_reply_by_ip.len() >= MAX_RATE_LIMIT_IPS
                        && !last_reply_by_ip.contains_key(&src.ip())
                    {
                        let cutoff = Duration::from_secs(5);
                        last_reply_by_ip
                            .retain(|_, ts| now.saturating_duration_since(*ts) < cutoff);
                        if last_reply_by_ip.len() >= MAX_RATE_LIMIT_IPS {
                            if let Some(oldest) = last_reply_by_ip
                                .iter()
                                .min_by_key(|(_, ts)| *ts)
                                .map(|(&k, _)| k)
                            {
                                last_reply_by_ip.remove(&oldest);
                            }
                        }
                    }
                    last_reply_by_ip.insert(src.ip(), Instant::now());

                    let payload = if is_tailscale_or_loopback_source(src.ip()) {
                        &payloads.tailscale_payload
                    } else {
                        &payloads.lan_payload
                    };
                    if let Err(err) = socket.send_to(payload, src) {
                        tracing::debug!(peer = %src, error = %err, "UDP discovery send_to failed");
                    }
                }
            }
        }) {
        Ok(handle) => handle,
        Err(err) => {
            tracing::warn!(error = %err, "failed to spawn UDP discovery responder thread");
            return None;
        }
    };

    Some(DiscoveryHandle {
        #[cfg(test)]
        local_addr,
        shutdown,
        thread: Some(thread),
    })
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, RwLock};
    use std::time::Duration;

    use crate::tray::TailscalePeer;

    use super::{
        build_discovery_response_json, build_discovery_response_json_with_velox_id,
        is_allowed_discovery_source, is_tailscale_or_loopback_source,
        parse_discovered_tag_peer_json, resolve_peer_by_user_tag_on_targets,
        start_discovery_responder_inner, DiscoveryConfig, DISCOVERY_MAGIC, MAX_RESPONSE_BYTES,
    };

    #[test]
    fn allowed_discovery_source_accepts_private_and_rejects_public_ips() {
        let allowed: [IpAddr; 13] = [
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(127, 255, 255, 254)),
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(172, 16, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(172, 31, 255, 254)),
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 3)),
            IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(100, 70, 188, 79)),
            IpAddr::V4(Ipv4Addr::new(100, 127, 255, 254)),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V6("fc00::1".parse().expect("valid ipv6")),
            IpAddr::V6("fd7a:115c:a1e0::1".parse().expect("valid ipv6")),
            IpAddr::V6("fe80::1".parse().expect("valid ipv6")),
        ];
        for ip in allowed {
            assert!(
                is_allowed_discovery_source(ip),
                "expected {ip} to be allowed"
            );
        }

        let rejected: [IpAddr; 10] = [
            IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)),
            IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)),
            IpAddr::V4(Ipv4Addr::new(100, 63, 255, 255)),
            IpAddr::V4(Ipv4Addr::new(100, 128, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(172, 15, 255, 255)),
            IpAddr::V4(Ipv4Addr::new(172, 32, 0, 1)),
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            IpAddr::V6("2001:4860:4860::8888".parse().expect("valid ipv6")),
            IpAddr::V6("fec0::1".parse().expect("valid ipv6")),
            IpAddr::V6("::ffff:8.8.8.8".parse().expect("valid ipv6")),
        ];
        for ip in rejected {
            assert!(
                !is_allowed_discovery_source(ip),
                "expected {ip} to be rejected"
            );
        }
    }

    #[test]
    fn discovery_json_escapes_special_chars_and_bounds_response_size() {
        let peers = vec![
            TailscalePeer {
                name: "cosmin\"pc\\1\n\t\x01".to_owned(),
                ip: "100.95.240.45".to_owned(),
                os: "windows".to_owned(),
                online: true,
            },
            TailscalePeer {
                name: "cosmin-pixel".to_owned(),
                ip: "100.123.217.67".to_owned(),
                os: "android".to_owned(),
                online: false,
            },
        ];

        let raw = build_discovery_response_json(
            "COSMIN-\"FISSO\"\\",
            "192.168.1.3",
            Some("100.70.188.79"),
            47984,
            &peers,
        );
        let text = String::from_utf8(raw).expect("valid utf-8");
        assert!(text.len() <= MAX_RESPONSE_BYTES);
        let ver = crate::updater::APP_VERSION;
        assert!(text.starts_with(&format!(r#"{{"v":1,"host":{{"name":"COSMIN-\"FISSO\"\\","os":"windows","ip":"100.70.188.79","lan_ip":"192.168.1.3","port":47984,"online":true,"velox":true,"app_version":"{ver}","update_port":47987}},"peers":["#)));
        assert!(text.contains(r#""name":"cosmin\"pc\\1\n\t\u0001""#));
        assert!(text.ends_with("]}"));

        // Fallback to lan_ip when tailscale_ip is None.
        let lan_only = String::from_utf8(build_discovery_response_json(
            "HOST-LAN",
            "192.168.1.50",
            None,
            47984,
            &[],
        ))
        .expect("valid utf-8");
        assert_eq!(
            lan_only,
            format!(r#"{{"v":1,"host":{{"name":"HOST-LAN","os":"windows","ip":"192.168.1.50","lan_ip":"192.168.1.50","port":47984,"online":true,"velox":true,"app_version":"{ver}","update_port":47987}},"peers":[]}}"#)
        );

        // Stress test with 100 peers: must stay <= MAX_RESPONSE_BYTES and end cleanly with `]}`.
        let many_peers: Vec<TailscalePeer> = (0..100)
            .map(|i| TailscalePeer {
                name: format!("device-node-{i:03}"),
                ip: format!("100.64.0.{}", (i % 250) + 1),
                os: "android".to_owned(),
                online: i % 2 == 0,
            })
            .collect();
        let bounded = build_discovery_response_json(
            "COSMIN-FISSO",
            "192.168.1.3",
            Some("100.70.188.79"),
            47984,
            &many_peers,
        );
        assert!(bounded.len() <= MAX_RESPONSE_BYTES);
        let bounded_str = String::from_utf8(bounded).expect("valid utf-8");
        assert!(bounded_str.ends_with("}]}"));
        assert!(!bounded_str.contains(",]"));
        assert!(!bounded_str.contains(",}"));
    }

    #[test]
    fn discovery_responder_roundtrip_on_loopback() {
        let shutdown = Arc::new(AtomicBool::new(false));
        let handle = start_discovery_responder_inner(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            DiscoveryConfig {
                host_name: "COSMIN-FISSO".to_owned(),
                velox_id: None,
                user_tag: Arc::new(RwLock::new(None)),
                lan_ip: "192.168.1.3".to_owned(),
                tailscale_ip: Some("100.70.188.79".to_owned()),
                port: 47984,
                shutdown: Arc::clone(&shutdown),
            },
            Box::new(|_| {
                vec![
                    TailscalePeer {
                        name: "cosmin".to_owned(),
                        ip: "100.95.240.45".to_owned(),
                        os: "windows".to_owned(),
                        online: true,
                    },
                    TailscalePeer {
                        name: "cosmin-pixel".to_owned(),
                        ip: "100.123.217.67".to_owned(),
                        os: "android".to_owned(),
                        online: true,
                    },
                ]
            }),
            Box::new(|| ("192.168.1.3".to_owned(), Some("100.70.188.79".to_owned()))),
        )
        .expect("discovery responder should bind loopback ephemeral port");

        assert!(is_tailscale_or_loopback_source(IpAddr::V4(Ipv4Addr::new(
            100, 123, 217, 67
        ))));
        assert!(is_tailscale_or_loopback_source(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(!is_tailscale_or_loopback_source(IpAddr::V4(Ipv4Addr::new(
            192, 168, 1, 50
        ))));

        let server_addr = handle.local_addr();
        let client = UdpSocket::bind("127.0.0.1:0").expect("bind test client");

        // Invalid magic must be ignored silently.
        client
            .set_read_timeout(Some(Duration::from_millis(120)))
            .expect("set short timeout");
        client
            .send_to(b"WRONGMAG", server_addr)
            .expect("send invalid probe");
        let mut resp = [0u8; 2048];
        assert!(
            client.recv_from(&mut resp).is_err(),
            "invalid probe magic should not receive a reply"
        );

        // Valid probe must receive compact JSON response.
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set timeout");
        client
            .send_to(DISCOVERY_MAGIC, server_addr)
            .expect("send valid probe");
        let (len, from) = client
            .recv_from(&mut resp)
            .expect("expected discovery reply");
        assert_eq!(from, server_addr);
        assert!(len <= MAX_RESPONSE_BYTES);
        let body = std::str::from_utf8(&resp[..len]).expect("valid utf-8 reply");
        let ver = crate::updater::APP_VERSION;
        assert_eq!(
            body,
            format!(r#"{{"v":1,"host":{{"name":"COSMIN-FISSO","os":"windows","ip":"100.70.188.79","lan_ip":"192.168.1.3","port":47984,"online":true,"velox":true,"app_version":"{ver}","update_port":47987}},"peers":[{{"name":"cosmin","os":"windows","ip":"100.95.240.45","online":true}},{{"name":"cosmin-pixel","os":"android","ip":"100.123.217.67","online":true}}]}}"#)
        );

        handle.stop();
    }

    #[test]
    fn discovery_json_advertises_app_version_velox_id_and_user_tag() {
        let with_id = String::from_utf8(build_discovery_response_json_with_velox_id(
            "COSMIN-FISSO",
            Some("VLX-7F3A-9C1B"),
            Some("Cosmin#48291"),
            "192.168.1.3",
            None,
            47984,
            &[],
        ))
        .expect("valid utf-8");
        assert!(with_id.len() <= MAX_RESPONSE_BYTES);
        assert!(with_id.contains(&format!(r#""app_version":"{}""#, crate::updater::APP_VERSION)));
        assert!(with_id.contains(r#""velox_id":"VLX-7F3A-9C1B""#));
        assert!(with_id.contains(r#""user_tag":"Cosmin#48291""#));

        let parsed = parse_discovered_tag_peer_json(&with_id, "192.168.1.3")
            .expect("discovery JSON with user_tag must parse");
        assert_eq!(parsed.user_tag, "Cosmin#48291");
        assert_eq!(parsed.host_name, "COSMIN-FISSO");
        assert_eq!(parsed.velox_id.as_deref(), Some("VLX-7F3A-9C1B"));
        assert_eq!(parsed.ip, "192.168.1.3");
        assert_eq!(parsed.lan_ip.as_deref(), Some("192.168.1.3"));
        assert_eq!(parsed.port, 47984);

        let blank_id = String::from_utf8(build_discovery_response_json_with_velox_id(
            "COSMIN-FISSO",
            Some("   "),
            Some("invalid_tag"),
            "192.168.1.3",
            None,
            47984,
            &[],
        ))
        .expect("valid utf-8");
        assert!(!blank_id.contains("velox_id"));
        assert!(!blank_id.contains("user_tag"));
        assert!(parse_discovered_tag_peer_json(&blank_id, "192.168.1.3").is_none());
    }

    #[test]
    fn resolve_peer_by_user_tag_roundtrip_and_live_tag_hot_update() {
        let shutdown = Arc::new(AtomicBool::new(false));
        let tag_slot = Arc::new(RwLock::new(Some("Cosmin#48291".to_owned())));
        let handle = start_discovery_responder_inner(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            DiscoveryConfig {
                host_name: "STUDIO-PC".to_owned(),
                velox_id: Some("VLX-1234-ABCD".to_owned()),
                user_tag: Arc::clone(&tag_slot),
                lan_ip: "192.168.1.44".to_owned(),
                tailscale_ip: Some("100.70.188.79".to_owned()),
                port: 47984,
                shutdown: Arc::clone(&shutdown),
            },
            Box::new(|_| Vec::new()),
            Box::new(|| ("192.168.1.44".to_owned(), Some("100.70.188.79".to_owned()))),
        )
        .expect("bind loopback responder");

        let target_addr = handle.local_addr();
        let found = resolve_peer_by_user_tag_on_targets(
            "cosmin#48291",
            &[target_addr],
            Duration::from_millis(800),
        )
        .expect("case-insensitive tag lookup must succeed");
        assert_eq!(found.user_tag, "Cosmin#48291");
        assert_eq!(found.host_name, "STUDIO-PC");
        assert_eq!(found.velox_id.as_deref(), Some("VLX-1234-ABCD"));
        assert_eq!(found.ip, "100.70.188.79");
        assert_eq!(found.lan_ip.as_deref(), Some("192.168.1.44"));

        // Live username update should be served immediately without waiting for PEER_CACHE_TTL.
        *tag_slot.write().expect("lock") = Some("CosminPro#99001".to_owned());
        std::thread::sleep(Duration::from_millis(60));
        let updated = resolve_peer_by_user_tag_on_targets(
            "COSMINPRO#99001",
            &[target_addr],
            Duration::from_millis(800),
        )
        .expect("updated tag must resolve immediately");
        assert_eq!(updated.user_tag, "CosminPro#99001");

        let missing = resolve_peer_by_user_tag_on_targets(
            "Nobody#00001",
            &[target_addr],
            Duration::from_millis(200),
        );
        assert!(missing.is_none());

        handle.stop();
    }
}
