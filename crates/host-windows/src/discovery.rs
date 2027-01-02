use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use velox_core::friends::{format_user_tag, parse_user_tag};
use velox_core::mdns::{
    build_mdns_query_packet, build_mdns_response_packet, parse_mdns_packet, MdnsPacket,
    MdnsPeerRecord, MDNS_MULTICAST_V4, MDNS_PORT,
};
use velox_core::settings::sanitize_device_name;
use velox_core::wol::normalize_mac_address;

use crate::telemetry::{read_host_power_telemetry, HostPowerTelemetry};
use crate::tray::{discover_tailscale_status_peers, TailscalePeer};
use crate::{discover_local_lan_ifaces, discover_local_lan_ips, discover_tailscale_ipv4};

/// Computes the directed IPv4 subnet broadcast address for `ip/prefix_len` (`u32::from(ip) | !mask`).
///
/// Handles arbitrary CIDR prefixes (`/16`, `/22`, `/23`, `/24`, etc.) and edge cases (`0` ->
/// `255.255.255.255`, `31` -> `ip | 1`, `>= 32` -> `ip`) without shift overflow.
pub fn compute_subnet_broadcast(ip: Ipv4Addr, prefix_len: u8) -> Ipv4Addr {
    let mask: u32 = match prefix_len {
        0 => 0,
        1..=31 => !0u32 << (32 - u32::from(prefix_len)),
        _ => !0u32,
    };
    Ipv4Addr::from(u32::from(ip) | !mask)
}

/// UDP port for Velox LAN / Tailscale peer discovery probes.
pub const DISCOVERY_PORT: u16 = 47986;

/// Magic header required at the start of every discovery probe datagram.
pub const DISCOVERY_MAGIC: &[u8] = b"VLXDISC1";

/// Maximum response payload size (fits comfortably inside a single 1280B WireGuard/Tailscale UDP datagram).
const MAX_RESPONSE_BYTES: usize = 1150;

/// Minimum time between `tailscale status` refreshes.
const PEER_CACHE_TTL: Duration = Duration::from_secs(10);

/// Minimum interval between local host power/battery queries for `VLXDISC1` replies.
const POWER_TELEMETRY_CACHE_TTL: Duration = Duration::from_secs(10);

/// Minimum interval between outbound discovery replies per source IP (anti-amplification).
const MIN_REPLY_INTERVAL: Duration = Duration::from_millis(50);

/// RFC 6762 §6 minimum interval between multicast replies sent to `224.0.0.251:5353`.
const MDNS_MULTICAST_COOLDOWN: Duration = Duration::from_secs(1);

/// Maximum tracked source IPs for per-IP discovery rate limiting.
const MAX_RATE_LIMIT_IPS: usize = 256;

/// Socket read timeout so the responder thread observes `shutdown` promptly.
const SOCKET_READ_TIMEOUT: Duration = Duration::from_millis(250);

type PeerProvider = Box<dyn Fn(Option<&str>) -> Vec<TailscalePeer> + Send + 'static>;
type NetworkProvider =
    Box<dyn Fn() -> (String, Option<String>, Option<String>) + Send + 'static>;
type PowerProvider = Box<dyn Fn() -> HostPowerTelemetry + Send + 'static>;

fn cached_host_power_telemetry() -> HostPowerTelemetry {
    static CACHE: Mutex<Option<(Instant, HostPowerTelemetry)>> = Mutex::new(None);
    let now = Instant::now();
    if let Ok(mut guard) = CACHE.lock() {
        if let Some((ts, cached)) = *guard {
            if now.saturating_duration_since(ts) < POWER_TELEMETRY_CACHE_TTL {
                return cached;
            }
        }
        let fresh = read_host_power_telemetry();
        *guard = Some((now, fresh));
        return fresh;
    }
    read_host_power_telemetry()
}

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

/// Active Velox peer discovered on LAN via `VLXDISC1` UDP broadcast and/or mDNS `_velox._udp.local.`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredNamePeer {
    pub name: String,
    pub velox_id: Option<String>,
    pub user_tag: Option<String>,
    pub os: String,
    pub ip: String,
    pub lan_ip: Option<String>,
    pub mac_address: Option<String>,
    pub port: u16,
    pub online: bool,
    pub velox_ready: bool,
    pub battery_pct: Option<u8>,
    pub charging: bool,
    pub rtt_ms: Option<u16>,
}

/// Pure helper selecting the preferred physical Wake-on-LAN MAC address from enumerated LAN
/// adapters, strictly prioritizing wired Ethernet (`is_ethernet == true`) over Wi-Fi.
pub(crate) fn select_primary_lan_mac(adapters: &[crate::LocalLanInterface]) -> Option<String> {
    if let Some(eth_mac) = adapters.iter().find_map(|a| {
        a.is_ethernet
            .then_some(a.mac_address.as_deref())
            .flatten()
            .and_then(normalize_mac_address)
    }) {
        return Some(eth_mac);
    }
    adapters
        .iter()
        .find_map(|a| a.mac_address.as_deref().and_then(normalize_mac_address))
}

/// Resolves the unicast Ethernet MAC address (`AA:BB:CC:DD:EE:FF`) of the local Windows LAN
/// interface bound to a strictly private RFC1918 IPv4 address via `iphlpapi::SendARP` (~0.1 ms).
///
/// Returns `None` for loopback, Tailscale CGNAT, public WAN IPs, or invalid/multicast/zero MACs.
pub fn discover_lan_mac_via_arp(lan_ip: &str) -> Option<String> {
    let v4 = lan_ip.trim().parse::<Ipv4Addr>().ok()?;
    if !is_private_lan_ipv4(v4) {
        return None;
    }

    #[cfg(windows)]
    {
        #[link(name = "iphlpapi")]
        extern "system" {
            fn SendARP(
                dest_ip: u32,
                src_ip: u32,
                mac_addr: *mut u32,
                phy_addr_len: *mut u32,
            ) -> u32;
        }

        // Win32 `IPAddr` is an IPv4 address in network byte order (`[a, b, c, d]` in memory,
        // equivalent to `u32::from_ne_bytes(v4.octets())` / `u32::from(v4).to_be()`).
        // `pMacAddr` is documented by Microsoft as a 4-byte-aligned array of at least 2 `ULONG`s.
        let dest_ip = u32::from_ne_bytes(v4.octets());
        let mut mac_words = [0u32; 2];
        let mut phy_len: u32 = 6;
        // SAFETY: `mac_words` provides 8 4-byte-aligned writable bytes (`>= phy_len = 6`) and `phy_len` is valid.
        let status = unsafe { SendARP(dest_ip, 0, mac_words.as_mut_ptr(), &mut phy_len) };
        if status != 0 || phy_len != 6 {
            return None;
        }
        let w0 = mac_words[0].to_ne_bytes();
        let w1 = mac_words[1].to_ne_bytes();
        let raw_mac = format!(
            "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
            w0[0], w0[1], w0[2], w0[3], w1[0], w1[1]
        );
        normalize_mac_address(&raw_mac)
    }

    #[cfg(not(windows))]
    {
        let _ = v4;
        None
    }
}

/// Resolves this PC's primary physical Wake-on-LAN MAC address (`AA:BB:CC:DD:EE:FF`), strictly
/// prioritizing wired Ethernet (`IF_TYPE_ETHERNET_CSMACD`) over Wi-Fi from active physical LAN
/// adapters, and falling back to `SendARP` only when no adapter reported a valid 6-byte MAC.
pub fn discover_primary_lan_mac() -> Option<String> {
    let adapters = crate::discover_local_lan_adapters();
    if let Some(mac) = select_primary_lan_mac(&adapters) {
        return Some(mac);
    }
    for lan_ip in discover_local_lan_ips() {
        if let Some(mac) = discover_lan_mac_via_arp(&lan_ip) {
            return Some(mac);
        }
    }
    None
}

/// Case-insensitive multi-token substring match against a device's readable `name` and optional `user_tag`.
/// Returns `true` when `query` is empty or whitespace-only.
pub fn matches_device_search_query(query: &str, name: &str, user_tag: Option<&str>) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    let name_lower = name.to_lowercase();
    let tag_lower = user_tag.map(str::to_lowercase);
    trimmed.split_whitespace().all(|token| {
        let tok = token.to_lowercase();
        name_lower.contains(&tok) || tag_lower.as_deref().is_some_and(|t| t.contains(&tok))
    })
}

/// Handle for the background UDP discovery + best-effort mDNS responder threads.
pub struct DiscoveryHandle {
    #[cfg(test)]
    local_addr: SocketAddr,
    #[cfg(test)]
    mdns_local_addr: Option<SocketAddr>,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    mdns_thread: Option<JoinHandle<()>>,
}

impl DiscoveryHandle {
    #[cfg(test)]
    fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    #[cfg(test)]
    fn mdns_local_addr(&self) -> Option<SocketAddr> {
        self.mdns_local_addr
    }

    /// Signals both discovery and mDNS responders to exit and joins their background threads.
    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.mdns_thread.take() {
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

fn is_private_lan_ipv4(v4: Ipv4Addr) -> bool {
    let [a, b, _, _] = v4.octets();
    let is_cgnat = a == 100 && (b & 0xC0) == 64;
    v4.is_private() && !v4.is_loopback() && !is_cgnat
}

fn is_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    }
}

fn validate_discovered_ip_field(raw: Option<String>, fallback_addr: IpAddr) -> Option<String> {
    let parsed = raw?.trim().parse::<IpAddr>().ok()?;
    if !is_allowed_discovery_source(parsed) {
        return None;
    }
    if is_loopback_ip(parsed) && !is_loopback_ip(fallback_addr) {
        return None;
    }
    Some(parsed.to_string())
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
    build_discovery_response_json_full(
        host_name,
        velox_id,
        user_tag,
        lan_ip,
        tailscale_ip,
        None,
        port,
        peers,
    )
}

/// Builds a compact discovery JSON response optionally advertising `velox_id`, `user_tag`, and
/// normalized LAN Ethernet `mac_address` (`AA:BB:CC:DD:EE:FF`) for 1-tap Wake-on-LAN, plus
/// cached (`>= 10s`) host battery telemetry (`"bat"`/`"chg"`) when a system battery is present.
#[allow(clippy::too_many_arguments)]
pub fn build_discovery_response_json_full(
    host_name: &str,
    velox_id: Option<&str>,
    user_tag: Option<&str>,
    lan_ip: &str,
    tailscale_ip: Option<&str>,
    mac_address: Option<&str>,
    port: u16,
    peers: &[TailscalePeer],
) -> Vec<u8> {
    build_discovery_response_json_with_power(
        host_name,
        velox_id,
        user_tag,
        lan_ip,
        tailscale_ip,
        mac_address,
        port,
        peers,
        cached_host_power_telemetry(),
    )
}

#[allow(clippy::too_many_arguments)]
fn build_discovery_response_json_with_power(
    host_name: &str,
    velox_id: Option<&str>,
    user_tag: Option<&str>,
    lan_ip: &str,
    tailscale_ip: Option<&str>,
    mac_address: Option<&str>,
    port: u16,
    peers: &[TailscalePeer],
    power: HostPowerTelemetry,
) -> Vec<u8> {
    let clean_name = sanitize_device_name(host_name);
    let display_name = if clean_name.is_empty() {
        "velox-host"
    } else {
        clean_name.as_str()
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
    let clean_mac = mac_address.and_then(normalize_mac_address);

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
    if let Some(ref mac) = clean_mac {
        let _ = write!(json, ",\"mac\":\"{mac}\"");
    }
    if let Some(pct) = power.battery_pct {
        let _ = write!(json, ",\"bat\":{},\"chg\":{}", pct.min(100), power.charging);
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
    display_name: String,
    user_tag: Option<String>,
    tailscale_payload: Vec<u8>,
    lan_payload: Vec<u8>,
}

struct CachedMdnsPayload {
    refreshed_at: Instant,
    display_name: String,
    user_tag: Option<String>,
    response_packet: Vec<u8>,
}

#[derive(Clone, Copy)]
enum MdnsBindMode {
    ProductionMulticast,
    #[cfg(test)]
    Disabled,
    #[cfg(test)]
    TestLoopback,
}

fn resolve_live_display_name(
    fallback_host_name: &str,
    display_name: Option<&Arc<RwLock<String>>>,
) -> String {
    if let Some(slot) = display_name {
        if let Ok(guard) = slot.read() {
            let cleaned = sanitize_device_name(&guard);
            if !cleaned.is_empty() {
                return cleaned;
            }
        }
    }
    let fallback = sanitize_device_name(fallback_host_name);
    if fallback.is_empty() {
        "velox-host".to_owned()
    } else {
        fallback
    }
}

fn is_accepting_live(flag: Option<&Arc<AtomicBool>>) -> bool {
    flag.is_none_or(|f| f.load(Ordering::Relaxed))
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

fn extract_json_u8(obj: &str, key: &str) -> Option<u8> {
    let raw = find_json_obj_field(obj, key)?.trim();
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u8>().ok()
}

fn extract_json_bool(obj: &str, key: &str) -> Option<bool> {
    match find_json_obj_field(obj, key)?.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// Parses a `VLXDISC1` JSON discovery reply and extracts the `host` descriptor if it carries
/// a valid Parsec-style `user_tag` (`Username#12345`).
pub fn parse_discovered_tag_peer_json(json: &str, fallback_ip: &str) -> Option<DiscoveredTagPeer> {
    let fallback_addr = fallback_ip.trim().parse::<IpAddr>().ok()?;
    if !is_allowed_discovery_source(fallback_addr) {
        return None;
    }

    let host_obj = find_json_obj_field(json, "host")?;
    let raw_tag = extract_json_string(host_obj, "user_tag")?;
    let (u, c) = parse_user_tag(&raw_tag)?;
    let user_tag = format_user_tag(&u, &c);

    let host_name = extract_json_string(host_obj, "name")
        .map(|s| sanitize_device_name(&s))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| u.clone());
    let velox_id = extract_json_string(host_obj, "velox_id")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control));
    let os = extract_json_string(host_obj, "os")
        .map(|s| s.trim().chars().filter(|c| !c.is_control()).take(32).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "windows".to_owned());
    let ip = validate_discovered_ip_field(extract_json_string(host_obj, "ip"), fallback_addr)
        .unwrap_or_else(|| fallback_addr.to_string());
    let raw_lan_ip = extract_json_string(host_obj, "lan_ip")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let lan_ip = match raw_lan_ip {
        Some(raw) => validate_discovered_ip_field(Some(raw), fallback_addr),
        None => match fallback_addr {
            IpAddr::V4(v4) if v4.is_private() => Some(v4.to_string()),
            _ => None,
        },
    };
    let port = extract_json_u16(host_obj, "port").unwrap_or(velox_core::DEFAULT_PORT);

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

/// Parses any `VLXDISC1` JSON discovery reply into a [`DiscoveredNamePeer`] (with or without `user_tag`).
pub fn parse_discovered_name_peer_json(
    json: &str,
    fallback_ip: &str,
) -> Option<DiscoveredNamePeer> {
    let fallback_addr = fallback_ip.trim().parse::<IpAddr>().ok()?;
    if !is_allowed_discovery_source(fallback_addr) {
        return None;
    }

    let host_obj = find_json_obj_field(json, "host")?;
    let name = extract_json_string(host_obj, "name")
        .map(|s| sanitize_device_name(&s))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Velox PC".to_owned());
    let velox_id = extract_json_string(host_obj, "velox_id")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control));
    let user_tag = extract_json_string(host_obj, "user_tag")
        .and_then(|raw| parse_user_tag(&raw).map(|(u, c)| format_user_tag(&u, &c)));
    let os = extract_json_string(host_obj, "os")
        .map(|s| {
            s.trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(32)
                .collect::<String>()
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "windows".to_owned());
    let ip = validate_discovered_ip_field(extract_json_string(host_obj, "ip"), fallback_addr)
        .unwrap_or_else(|| fallback_addr.to_string());
    let raw_lan_ip = extract_json_string(host_obj, "lan_ip")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let lan_ip = match raw_lan_ip {
        Some(raw) => validate_discovered_ip_field(Some(raw), fallback_addr),
        None => match fallback_addr {
            IpAddr::V4(v4) if v4.is_private() => Some(v4.to_string()),
            _ => None,
        },
    };
    let mac_address =
        extract_json_string(host_obj, "mac").and_then(|raw| normalize_mac_address(&raw));
    let port = extract_json_u16(host_obj, "port").unwrap_or(velox_core::DEFAULT_PORT);
    let battery_pct = extract_json_u8(host_obj, "bat").filter(|&b| b <= 100);
    let charging = extract_json_bool(host_obj, "chg").unwrap_or(false);

    Some(DiscoveredNamePeer {
        name,
        velox_id,
        user_tag,
        os,
        ip,
        lan_ip,
        mac_address,
        port,
        online: true,
        velox_ready: true,
        battery_pct,
        charging,
        rtt_ms: None,
    })
}

fn discovered_name_peer_from_mdns(
    rec: MdnsPeerRecord,
    src_ip: IpAddr,
) -> Option<DiscoveredNamePeer> {
    if !is_allowed_discovery_source(src_ip) {
        return None;
    }
    let validated_rec_ip = rec
        .ipv4
        .trim()
        .parse::<Ipv4Addr>()
        .ok()
        .filter(|v4| {
            is_allowed_discovery_source(IpAddr::V4(*v4))
                && !(v4.is_loopback() && !is_loopback_ip(src_ip))
        })
        .map(IpAddr::V4);
    let effective_ip = validated_rec_ip.unwrap_or(src_ip);
    let effective_ip_str = effective_ip.to_string();
    let lan_ip = match effective_ip {
        IpAddr::V4(v4) if v4.is_private() || (v4.is_loopback() && is_loopback_ip(src_ip)) => {
            Some(effective_ip_str.clone())
        }
        _ => None,
    };
    let clean_name = {
        let s = sanitize_device_name(&rec.name);
        if s.is_empty() {
            "Velox PC".to_owned()
        } else {
            s
        }
    };
    Some(DiscoveredNamePeer {
        name: clean_name,
        velox_id: rec.velox_id,
        user_tag: rec.user_tag,
        os: rec.os,
        ip: effective_ip_str,
        lan_ip,
        mac_address: rec
            .mac_address
            .as_deref()
            .and_then(normalize_mac_address),
        port: rec.port,
        online: true,
        velox_ready: true,
        battery_pct: None,
        charging: false,
        rtt_ms: None,
    })
}

fn upsert_discovered_name_peer(peers: &mut Vec<DiscoveredNamePeer>, incoming: DiscoveredNamePeer) {
    if let Some(existing) = peers.iter_mut().find(|ex| {
        if let (Some(a), Some(b)) = (
            ex.velox_id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
            incoming.velox_id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        ) {
            if !a.eq_ignore_ascii_case(b) {
                return false;
            }
        }
        let same_vid = match (ex.velox_id.as_deref(), incoming.velox_id.as_deref()) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            _ => false,
        };
        let same_endpoint = ex.port == incoming.port
            && (ex.ip == incoming.ip
                || ex.lan_ip.as_deref() == Some(incoming.ip.as_str())
                || incoming.lan_ip.as_deref() == Some(ex.ip.as_str())
                || (ex.lan_ip.is_some() && ex.lan_ip == incoming.lan_ip));
        same_vid || same_endpoint
    }) {
        if existing.velox_id.is_none() && incoming.velox_id.is_some() {
            existing.velox_id = incoming.velox_id;
        }
        if existing.user_tag.is_none() && incoming.user_tag.is_some() {
            existing.user_tag = incoming.user_tag;
        }
        if existing.lan_ip.is_none() && incoming.lan_ip.is_some() {
            existing.lan_ip = incoming.lan_ip;
        }
        if existing.mac_address.is_none() && incoming.mac_address.is_some() {
            existing.mac_address = incoming.mac_address;
        }
        if existing.os.eq_ignore_ascii_case("unknown") && !incoming.os.eq_ignore_ascii_case("unknown")
        {
            existing.os = incoming.os;
        }
        if existing.name == "Velox PC" && !incoming.name.is_empty() {
            existing.name = incoming.name;
        }
        if incoming.battery_pct.is_some() {
            existing.battery_pct = incoming.battery_pct;
            existing.charging = incoming.charging;
        } else if incoming.charging {
            existing.charging = true;
        }
        if let Some(in_rtt) = incoming.rtt_ms {
            existing.rtt_ms = Some(match existing.rtt_ms {
                Some(cur) => cur.min(in_rtt),
                None => in_rtt,
            });
        }
        existing.online |= incoming.online;
        existing.velox_ready |= incoming.velox_ready;
        return;
    }
    peers.push(incoming);
}

/// Probes LAN broadcasts (`VLXDISC1` on `:47986`) and mDNS multicast (`224.0.0.251:5353`)
/// simultaneously, collecting and deduplicating all active Velox peers on the local network.
pub fn discover_lan_and_mdns_peers(
    timeout: Duration,
    local_ips: &[String],
) -> Vec<DiscoveredNamePeer> {
    if timeout.is_zero() {
        return Vec::new();
    }

    let mut udp_targets: Vec<SocketAddr> = Vec::with_capacity(local_ips.len() + 4);
    let mut seen_targets: HashSet<SocketAddr> = HashSet::new();
    let global_bcast = SocketAddr::from((Ipv4Addr::BROADCAST, DISCOVERY_PORT));
    if seen_targets.insert(global_bcast) {
        udp_targets.push(global_bcast);
    }

    let mut exclude_ips: HashSet<String> = HashSet::with_capacity(local_ips.len() + 8);
    exclude_ips.insert("127.0.0.1".to_owned());
    exclude_ips.insert("::1".to_owned());
    exclude_ips.insert("0.0.0.0".to_owned());
    let mut lan_ifaces: Vec<(Ipv4Addr, u8)> = Vec::new();
    let mut seen_ifaces: HashSet<Ipv4Addr> = HashSet::new();
    let enumerated_ifaces = discover_local_lan_ifaces();

    for &(v4, prefix_len) in &enumerated_ifaces {
        exclude_ips.insert(v4.to_string());
        if is_private_lan_ipv4(v4) && seen_ifaces.insert(v4) {
            lan_ifaces.push((v4, prefix_len));
            let subnet_bcast =
                SocketAddr::from((compute_subnet_broadcast(v4, prefix_len), DISCOVERY_PORT));
            if seen_targets.insert(subnet_bcast) {
                udp_targets.push(subnet_bcast);
            }
        }
    }

    for raw in local_ips {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            exclude_ips.insert(trimmed.to_owned());
        }
        if let Ok(v4) = trimmed.parse::<Ipv4Addr>() {
            if is_private_lan_ipv4(v4) {
                let prefix_len = enumerated_ifaces
                    .iter()
                    .find_map(|&(ip, p)| (ip == v4).then_some(p))
                    .unwrap_or(24);
                let subnet_bcast =
                    SocketAddr::from((compute_subnet_broadcast(v4, prefix_len), DISCOVERY_PORT));
                if seen_targets.insert(subnet_bcast) {
                    udp_targets.push(subnet_bcast);
                }
                if seen_ifaces.insert(v4) {
                    lan_ifaces.push((v4, prefix_len));
                }
            }
        }
    }

    if lan_ifaces.is_empty() {
        for lan_str in discover_local_lan_ips() {
            if let Ok(v4) = lan_str.trim().parse::<Ipv4Addr>() {
                if is_private_lan_ipv4(v4) && seen_ifaces.insert(v4) {
                    lan_ifaces.push((v4, 24));
                    let subnet_bcast =
                        SocketAddr::from((compute_subnet_broadcast(v4, 24), DISCOVERY_PORT));
                    if seen_targets.insert(subnet_bcast) {
                        udp_targets.push(subnet_bcast);
                    }
                }
            }
        }
    }

    let mdns_targets = [SocketAddr::from((MDNS_MULTICAST_V4, MDNS_PORT))];
    let mdns_listener = bind_mdns_multicast_socket().ok();
    if let Some(ref sock) = mdns_listener {
        let _ = sock.set_read_timeout(Some(Duration::from_millis(25)));
    }

    discover_lan_and_mdns_peers_on_targets(
        timeout,
        &udp_targets,
        &mdns_targets,
        &lan_ifaces,
        mdns_listener.as_ref(),
        &exclude_ips,
    )
}

/// Probes specific unicast IPv4 peers (e.g. online Tailscale hosts) with `VLXDISC1` on `:47986`
/// to identify which ones are actually running Velox (`velox_ready = true`) and obtain their live names.
pub fn probe_unicast_velox_peers(
    target_ips: &[String],
    timeout: Duration,
    local_ips: &[String],
) -> Vec<DiscoveredNamePeer> {
    if timeout.is_zero() || target_ips.is_empty() {
        return Vec::new();
    }
    let mut exclude_ips: HashSet<String> = HashSet::with_capacity(local_ips.len() + 8);
    exclude_ips.insert("127.0.0.1".to_owned());
    exclude_ips.insert("::1".to_owned());
    exclude_ips.insert("0.0.0.0".to_owned());
    for (v4, _) in discover_local_lan_ifaces() {
        exclude_ips.insert(v4.to_string());
    }
    for raw in local_ips {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            exclude_ips.insert(trimmed.to_owned());
        }
    }
    let mut udp_targets: Vec<SocketAddr> = Vec::with_capacity(target_ips.len());
    let mut seen: HashSet<SocketAddr> = HashSet::new();
    for raw in target_ips {
        let trimmed = raw.trim();
        if trimmed.is_empty() || exclude_ips.contains(trimmed) {
            continue;
        }
        if let Ok(v4) = trimmed.parse::<Ipv4Addr>() {
            if !v4.is_unspecified() && !v4.is_loopback() {
                let addr = SocketAddr::from((v4, DISCOVERY_PORT));
                if seen.insert(addr) {
                    udp_targets.push(addr);
                }
            }
        }
    }
    if udp_targets.is_empty() {
        return Vec::new();
    }
    discover_lan_and_mdns_peers_on_targets(timeout, &udp_targets, &[], &[], None, &exclude_ips)
}

/// Removes any discovered peer belonging to the local device itself, matching by
/// `velox_id`, `user_tag`, loopback address (`127.*` / `::1` / `0.0.0.0`), or local NIC IP.
pub fn filter_out_self_discovered_peers(
    peers: &mut Vec<DiscoveredNamePeer>,
    own_velox_id: Option<&str>,
    own_user_tag: Option<&str>,
    local_ips: &[String],
) {
    let clean_own_vid = own_velox_id.map(str::trim).filter(|s| !s.is_empty());
    let clean_own_tag = own_user_tag.map(str::trim).filter(|s| !s.is_empty());
    let mut own_ips: HashSet<String> = HashSet::with_capacity(local_ips.len() + 4);
    for raw in local_ips {
        let norm = raw.trim().trim_matches(['[', ']']).to_ascii_lowercase();
        if !norm.is_empty() {
            own_ips.insert(norm);
        }
    }
    let is_self_addr = |raw: &str| -> bool {
        let norm = raw.trim().trim_matches(['[', ']']).to_ascii_lowercase();
        if norm.is_empty() {
            return false;
        }
        norm == "localhost"
            || norm == "::1"
            || norm == "0:0:0:0:0:0:0:1"
            || norm == "0.0.0.0"
            || norm.starts_with("127.")
            || norm.starts_with("::ffff:127.")
            || own_ips.contains(&norm)
    };

    peers.retain(|peer| {
        if let (Some(ov), Some(pv)) = (
            clean_own_vid,
            peer.velox_id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        ) {
            if ov.eq_ignore_ascii_case(pv) {
                return false;
            }
        }
        if let (Some(ot), Some(pt)) = (
            clean_own_tag,
            peer.user_tag.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        ) {
            if ot.eq_ignore_ascii_case(pt) {
                return false;
            }
        }
        if is_self_addr(&peer.ip) {
            return false;
        }
        if peer.lan_ip.as_deref().is_some_and(is_self_addr) {
            return false;
        }
        true
    });
}

fn discover_lan_and_mdns_peers_on_targets(
    timeout: Duration,
    udp_targets: &[SocketAddr],
    mdns_targets: &[SocketAddr],
    lan_ifaces: &[(Ipv4Addr, u8)],
    mdns_listener: Option<&UdpSocket>,
    exclude_ips: &HashSet<String>,
) -> Vec<DiscoveredNamePeer> {
    let Ok(socket) = UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))) else {
        return Vec::new();
    };
    let _ = socket.set_broadcast(true);
    let _ = socket.set_multicast_ttl_v4(255);
    let _ = socket.set_read_timeout(Some(Duration::from_millis(35)));

    // Bind dedicated per-interface sockets (with `SO_BROADCAST` + explicit `IP_MULTICAST_IF`)
    // so BOTH `VLXDISC1` LAN broadcasts (using real subnet masks) AND mDNS queries exit on every
    // local private Wi-Fi/Ethernet adapter even when Tailscale/WSL2/Hyper-V owns the default route.
    let mut iface_sockets: Vec<(Ipv4Addr, u8, UdpSocket)> = Vec::new();
    for &(lan_v4, prefix_len) in lan_ifaces {
        let allowed_iface = is_private_lan_ipv4(lan_v4) || (cfg!(test) && lan_v4.is_loopback());
        if !allowed_iface {
            continue;
        }
        if let Ok(iface_sock) = UdpSocket::bind(SocketAddr::from((lan_v4, 0))) {
            let _ = iface_sock.set_broadcast(true);
            let _ = iface_sock.set_multicast_ttl_v4(255);
            let _ = set_ipv4_multicast_if(&iface_sock, lan_v4);
            let _ = iface_sock.set_nonblocking(true);
            iface_sockets.push((lan_v4, prefix_len, iface_sock));
        }
    }

    let mdns_query = build_mdns_query_packet();
    let send_probes = |sock: &UdpSocket, iface_socks: &[(Ipv4Addr, u8, UdpSocket)]| {
        for &target in udp_targets {
            let _ = sock.send_to(DISCOVERY_MAGIC, target);
        }
        if !udp_targets.is_empty() {
            for (lan_v4, prefix_len, iface_sock) in iface_socks {
                if is_private_lan_ipv4(*lan_v4) {
                    let global_bcast = SocketAddr::from((Ipv4Addr::BROADCAST, DISCOVERY_PORT));
                    let subnet_bcast = SocketAddr::from((
                        compute_subnet_broadcast(*lan_v4, *prefix_len),
                        DISCOVERY_PORT,
                    ));
                    let _ = iface_sock.send_to(DISCOVERY_MAGIC, global_bcast);
                    if subnet_bcast != global_bcast {
                        let _ = iface_sock.send_to(DISCOVERY_MAGIC, subnet_bcast);
                    }
                } else if cfg!(test) && lan_v4.is_loopback() {
                    for &target in udp_targets {
                        if target.ip().is_loopback() {
                            let _ = iface_sock.send_to(DISCOVERY_MAGIC, target);
                        }
                    }
                }
            }
        }
        for &target in mdns_targets {
            let _ = sock.send_to(&mdns_query, target);
            if matches!(target.ip(), IpAddr::V4(v4) if v4.is_multicast()) {
                for (_, _, iface_sock) in iface_socks {
                    let _ = iface_sock.send_to(&mdns_query, target);
                }
            }
        }
    };
    let mut probe_sent = Instant::now();
    send_probes(&socket, &iface_sockets);

    let start = Instant::now();
    let mut resent = false;
    let mut buf = [0u8; 2048];
    let mut peers: Vec<DiscoveredNamePeer> = Vec::new();

    let is_excluded = |peer: &DiscoveredNamePeer| -> bool {
        exclude_ips.contains(&peer.ip)
            || peer
                .lan_ip
                .as_deref()
                .is_some_and(|lan| exclude_ips.contains(lan))
    };

    while start.elapsed() < timeout {
        if !resent && start.elapsed() >= Duration::from_millis(250) && timeout > Duration::from_millis(300) {
            resent = true;
            probe_sent = Instant::now();
            send_probes(&socket, &iface_sockets);
        }

        // 1. Drain replies on ephemeral probe socket (VLXDISC1 JSON + RFC 6762 legacy unicast mDNS).
        match socket.recv_from(&mut buf) {
            Ok((len, src)) if is_allowed_discovery_source(src.ip()) => {
                let data = &buf[..len];
                if let Ok(text) = std::str::from_utf8(data) {
                    if let Some(mut peer) =
                        parse_discovered_name_peer_json(text, &src.ip().to_string())
                    {
                        peer.rtt_ms =
                            Some(probe_sent.elapsed().as_millis().min(u16::MAX as u128) as u16);
                        if !is_excluded(&peer) {
                            upsert_discovered_name_peer(&mut peers, peer);
                        }
                        continue;
                    }
                }
                if let Some(MdnsPacket::Announcement(rec)) = parse_mdns_packet(data) {
                    if let Some(peer) = discovered_name_peer_from_mdns(rec, src.ip()) {
                        if !is_excluded(&peer) {
                            upsert_discovered_name_peer(&mut peers, peer);
                        }
                    }
                }
            }
            Ok(_) => {}
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                        | std::io::ErrorKind::ConnectionReset
                ) => {}
            Err(_) => break,
        }

        // 2. Drain BOTH `VLXDISC1` JSON and legacy unicast mDNS replies on per-interface sockets.
        for (_, _, iface_sock) in &iface_sockets {
            for _ in 0..32 {
                match iface_sock.recv_from(&mut buf) {
                    Ok((len, src)) if is_allowed_discovery_source(src.ip()) => {
                        let data = &buf[..len];
                        if let Ok(text) = std::str::from_utf8(data) {
                            if let Some(mut peer) =
                                parse_discovered_name_peer_json(text, &src.ip().to_string())
                            {
                                peer.rtt_ms = Some(
                                    probe_sent.elapsed().as_millis().min(u16::MAX as u128) as u16,
                                );
                                if !is_excluded(&peer) {
                                    upsert_discovered_name_peer(&mut peers, peer);
                                }
                                continue;
                            }
                        }
                        if let Some(MdnsPacket::Announcement(rec)) = parse_mdns_packet(data) {
                            if let Some(peer) = discovered_name_peer_from_mdns(rec, src.ip()) {
                                if !is_excluded(&peer) {
                                    upsert_discovered_name_peer(&mut peers, peer);
                                }
                            }
                        }
                    }
                    _ => break,
                }
            }
        }

        // 3. Also drain multicast mDNS responses if port 5353 listener is available.
        if let Some(m_sock) = mdns_listener {
            if let Ok((len, src)) = m_sock.recv_from(&mut buf) {
                if is_allowed_discovery_source(src.ip()) {
                    if let Some(MdnsPacket::Announcement(rec)) = parse_mdns_packet(&buf[..len]) {
                        if let Some(peer) = discovered_name_peer_from_mdns(rec, src.ip()) {
                            if !is_excluded(&peer) {
                                upsert_discovered_name_peer(&mut peers, peer);
                            }
                        }
                    }
                }
            }
        }
    }

    peers.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.ip.cmp(&b.ip))
    });
    peers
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

    let mut lan_ifaces: Vec<(Ipv4Addr, u8)> = Vec::new();
    let mut seen_ifaces: HashSet<Ipv4Addr> = HashSet::new();
    for (v4, prefix_len) in discover_local_lan_ifaces() {
        if is_private_lan_ipv4(v4) && seen_ifaces.insert(v4) {
            lan_ifaces.push((v4, prefix_len));
            let subnet_bcast =
                SocketAddr::from((compute_subnet_broadcast(v4, prefix_len), DISCOVERY_PORT));
            if seen.insert(subnet_bcast) {
                targets.push(subnet_bcast);
            }
        }
    }
    if lan_ifaces.is_empty() {
        for lan_str in discover_local_lan_ips() {
            if let Ok(v4) = lan_str.trim().parse::<Ipv4Addr>() {
                if is_private_lan_ipv4(v4) && seen_ifaces.insert(v4) {
                    lan_ifaces.push((v4, 24));
                    let subnet_bcast =
                        SocketAddr::from((compute_subnet_broadcast(v4, 24), DISCOVERY_PORT));
                    if seen.insert(subnet_bcast) {
                        targets.push(subnet_bcast);
                    }
                }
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

    resolve_peer_by_user_tag_on_targets_with_ifaces(
        &canonical_target,
        &targets,
        &lan_ifaces,
        Duration::from_millis(1800),
    )
}

#[cfg(test)]
fn resolve_peer_by_user_tag_on_targets(
    target_tag: &str,
    targets: &[SocketAddr],
    timeout: Duration,
) -> Option<DiscoveredTagPeer> {
    resolve_peer_by_user_tag_on_targets_with_ifaces(target_tag, targets, &[], timeout)
}

fn resolve_peer_by_user_tag_on_targets_with_ifaces(
    target_tag: &str,
    targets: &[SocketAddr],
    lan_ifaces: &[(Ipv4Addr, u8)],
    timeout: Duration,
) -> Option<DiscoveredTagPeer> {
    let socket = UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))).ok()?;
    let _ = socket.set_broadcast(true);
    let _ = socket.set_read_timeout(Some(Duration::from_millis(40)));

    // Bind dedicated per-NIC sockets so `VLXDISC1` tag-lookup broadcasts always reach every
    // physical Wi-Fi/Ethernet subnet using its real CIDR mask even when Tailscale/WSL/Hyper-V
    // alters the default route.
    let mut iface_sockets: Vec<(Ipv4Addr, u8, UdpSocket)> = Vec::new();
    for &(lan_v4, prefix_len) in lan_ifaces {
        let allowed = is_private_lan_ipv4(lan_v4) || (cfg!(test) && lan_v4.is_loopback());
        if !allowed {
            continue;
        }
        if let Ok(iface_sock) = UdpSocket::bind(SocketAddr::from((lan_v4, 0))) {
            let _ = iface_sock.set_broadcast(true);
            let _ = iface_sock.set_nonblocking(true);
            iface_sockets.push((lan_v4, prefix_len, iface_sock));
        }
    }

    let send_all = |main_sock: &UdpSocket, iface_socks: &[(Ipv4Addr, u8, UdpSocket)]| {
        for &target in targets {
            let _ = main_sock.send_to(DISCOVERY_MAGIC, target);
        }
        for (lan_v4, prefix_len, iface_sock) in iface_socks {
            if is_private_lan_ipv4(*lan_v4) {
                let global_bcast = SocketAddr::from((Ipv4Addr::BROADCAST, DISCOVERY_PORT));
                let subnet_bcast = SocketAddr::from((
                    compute_subnet_broadcast(*lan_v4, *prefix_len),
                    DISCOVERY_PORT,
                ));
                let _ = iface_sock.send_to(DISCOVERY_MAGIC, global_bcast);
                if subnet_bcast != global_bcast {
                    let _ = iface_sock.send_to(DISCOVERY_MAGIC, subnet_bcast);
                }
            } else if cfg!(test) && lan_v4.is_loopback() {
                for &target in targets {
                    if target.ip().is_loopback() {
                        let _ = iface_sock.send_to(DISCOVERY_MAGIC, target);
                    }
                }
            }
        }
    };
    send_all(&socket, &iface_sockets);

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
            send_all(&socket, &iface_sockets);
        }

        // 1. Check replies on main wildcard socket.
        match socket.recv_from(&mut buf) {
            Ok((len, src)) => {
                if is_allowed_discovery_source(src.ip()) {
                    if let Ok(text) = std::str::from_utf8(&buf[..len]) {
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
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                        | std::io::ErrorKind::ConnectionReset
                ) => {}
            Err(_) => break,
        }

        // 2. Drain replies on per-interface bound sockets.
        for (_, _, iface_sock) in &iface_sockets {
            for _ in 0..16 {
                match iface_sock.recv_from(&mut buf) {
                    Ok((len, src)) if is_allowed_discovery_source(src.ip()) => {
                        if let Ok(text) = std::str::from_utf8(&buf[..len]) {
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
                    }
                    _ => break,
                }
            }
        }
    }

    None
}

#[cfg(windows)]
fn bind_reuseaddr_udp_v4(port: u16) -> std::io::Result<UdpSocket> {
    use std::os::windows::io::{FromRawSocket, RawSocket};

    const AF_INET: i32 = 2;
    const SOCK_DGRAM: i32 = 2;
    const IPPROTO_UDP: i32 = 17;
    const SOL_SOCKET: i32 = 0xFFFF;
    const SO_REUSEADDR: i32 = 0x0004;

    #[repr(C)]
    struct SockAddrIn {
        sin_family: u16,
        sin_port: u16,
        sin_addr: [u8; 4],
        sin_zero: [u8; 8],
    }

    #[link(name = "ws2_32")]
    extern "system" {
        fn socket(af: i32, sock_type: i32, protocol: i32) -> usize;
        fn setsockopt(
            s: usize,
            level: i32,
            optname: i32,
            optval: *const u8,
            optlen: i32,
        ) -> i32;
        fn bind(s: usize, name: *const u8, namelen: i32) -> i32;
        fn closesocket(s: usize) -> i32;
        fn WSAGetLastError() -> i32;
    }

    // Ensure WinSock2 is initialized by std before invoking raw ws2_32 functions.
    let _wsa_init = UdpSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;

    unsafe {
        let raw = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
        if raw == usize::MAX {
            return Err(std::io::Error::from_raw_os_error(WSAGetLastError()));
        }
        let yes: i32 = 1;
        if setsockopt(
            raw,
            SOL_SOCKET,
            SO_REUSEADDR,
            (&yes as *const i32).cast::<u8>(),
            std::mem::size_of::<i32>() as i32,
        ) != 0
        {
            let err = WSAGetLastError();
            closesocket(raw);
            return Err(std::io::Error::from_raw_os_error(err));
        }
        let addr = SockAddrIn {
            sin_family: AF_INET as u16,
            sin_port: port.to_be(),
            sin_addr: [0, 0, 0, 0],
            sin_zero: [0; 8],
        };
        if bind(
            raw,
            (&addr as *const SockAddrIn).cast::<u8>(),
            std::mem::size_of::<SockAddrIn>() as i32,
        ) != 0
        {
            let err = WSAGetLastError();
            closesocket(raw);
            return Err(std::io::Error::from_raw_os_error(err));
        }
        Ok(UdpSocket::from_raw_socket(raw as RawSocket))
    }
}

#[cfg(not(windows))]
fn bind_reuseaddr_udp_v4(port: u16) -> std::io::Result<UdpSocket> {
    UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)))
}

#[cfg(windows)]
fn set_ipv4_multicast_if(sock: &UdpSocket, iface: Ipv4Addr) -> std::io::Result<()> {
    use std::os::windows::io::AsRawSocket;

    const IPPROTO_IP: i32 = 0;
    const IP_MULTICAST_IF: i32 = 9;

    #[link(name = "ws2_32")]
    extern "system" {
        fn setsockopt(
            s: usize,
            level: i32,
            optname: i32,
            optval: *const u8,
            optlen: i32,
        ) -> i32;
        fn WSAGetLastError() -> i32;
    }

    let addr_bytes = iface.octets();
    let res = unsafe {
        setsockopt(
            sock.as_raw_socket() as usize,
            IPPROTO_IP,
            IP_MULTICAST_IF,
            addr_bytes.as_ptr(),
            addr_bytes.len() as i32,
        )
    };
    if res != 0 {
        return Err(std::io::Error::from_raw_os_error(unsafe {
            WSAGetLastError()
        }));
    }
    Ok(())
}

#[cfg(not(windows))]
fn set_ipv4_multicast_if(_sock: &UdpSocket, _iface: Ipv4Addr) -> std::io::Result<()> {
    Ok(())
}

fn bind_mdns_multicast_socket() -> std::io::Result<UdpSocket> {
    let sock = bind_reuseaddr_udp_v4(MDNS_PORT)?;
    let _ = sock.set_multicast_loop_v4(true);
    let _ = sock.set_multicast_ttl_v4(255);
    let mut joined_any = sock
        .join_multicast_v4(&MDNS_MULTICAST_V4, &Ipv4Addr::UNSPECIFIED)
        .is_ok();
    for lan_str in discover_local_lan_ips() {
        if let Ok(v4) = lan_str.trim().parse::<Ipv4Addr>() {
            if sock.join_multicast_v4(&MDNS_MULTICAST_V4, &v4).is_ok() {
                joined_any = true;
            }
        }
    }
    if !joined_any {
        tracing::debug!("mDNS multicast join did not attach to any interface; continuing best-effort");
    }
    Ok(sock)
}

fn default_network_provider(fallback_lan: String, fallback_ts: Option<String>) -> NetworkProvider {
    Box::new(move || {
        let lan = discover_local_lan_ips()
            .into_iter()
            .next()
            .unwrap_or_else(|| fallback_lan.clone());
        let ts = discover_tailscale_ipv4().or_else(|| fallback_ts.clone());
        let mac = discover_primary_lan_mac();
        (lan, ts, mac)
    })
}

/// Starts the background UDP discovery responder on `0.0.0.0:47986` plus a best-effort mDNS
/// responder on `224.0.0.251:5353`. Binding failure is non-fatal (logs a warning and returns `None`).
#[allow(dead_code)]
pub fn start_discovery_responder(config: DiscoveryConfig) -> Option<DiscoveryHandle> {
    let network_provider =
        default_network_provider(config.lan_ip.clone(), config.tailscale_ip.clone());
    start_discovery_responder_inner(
        SocketAddr::from(([0, 0, 0, 0], DISCOVERY_PORT)),
        config,
        None,
        None,
        MdnsBindMode::ProductionMulticast,
        Box::new(discover_tailscale_status_peers),
        network_provider,
    )
    .ok()
}

/// Starts the background UDP discovery responder + best-effort mDNS responder with live hot-swappable
/// `display_name` (overrides `config.host_name` when non-empty) and `accepting_connections` gate
/// (silences both `VLXDISC1` and mDNS replies immediately when `false`).
pub fn start_discovery_responder_with_controls(
    config: DiscoveryConfig,
    display_name: Arc<RwLock<String>>,
    accepting_connections: Arc<AtomicBool>,
) -> Result<DiscoveryHandle, String> {
    let network_provider =
        default_network_provider(config.lan_ip.clone(), config.tailscale_ip.clone());
    start_discovery_responder_inner(
        SocketAddr::from(([0, 0, 0, 0], DISCOVERY_PORT)),
        config,
        Some(display_name),
        Some(accepting_connections),
        MdnsBindMode::ProductionMulticast,
        Box::new(discover_tailscale_status_peers),
        network_provider,
    )
}

#[allow(clippy::too_many_arguments)]
fn spawn_mdns_responder_thread(
    mode: MdnsBindMode,
    host_name: String,
    velox_id: Option<String>,
    user_tag: Arc<RwLock<Option<String>>>,
    fallback_lan_ip: String,
    port: u16,
    shutdown: Arc<AtomicBool>,
    display_name: Option<Arc<RwLock<String>>>,
    accepting_connections: Option<Arc<AtomicBool>>,
) -> (Option<SocketAddr>, Option<JoinHandle<()>>) {
    let socket = match mode {
        #[cfg(test)]
        MdnsBindMode::Disabled => return (None, None),
        #[cfg(test)]
        MdnsBindMode::TestLoopback => match UdpSocket::bind(SocketAddr::from(([127, 0, 0, 1], 0))) {
            Ok(sock) => sock,
            Err(_) => return (None, None),
        },
        MdnsBindMode::ProductionMulticast => match bind_mdns_multicast_socket() {
            Ok(sock) => sock,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "Velox mDNS responder unavailable on 224.0.0.251:5353; continuing with UDP discovery only"
                );
                return (None, None);
            }
        },
    };

    if let Err(err) = socket.set_read_timeout(Some(SOCKET_READ_TIMEOUT)) {
        tracing::warn!(error = %err, "failed to configure mDNS socket timeout; disabling mDNS responder");
        return (None, None);
    }

    let local_addr = socket.local_addr().ok();
    let is_multicast = matches!(mode, MdnsBindMode::ProductionMulticast);

    let handle = match std::thread::Builder::new()
        .name("velox-mdns".to_owned())
        .spawn(move || {
            tracing::info!(
                bind_addr = ?local_addr,
                host_port = port,
                "Velox mDNS responder listening for _velox._udp.local."
            );
            let mut buf = [0u8; 1500];
            let mut last_reply_by_ip: HashMap<IpAddr, Instant> = HashMap::new();
            let mut last_multicast_reply: Option<Instant> = None;
            let mut cached: Option<CachedMdnsPayload> = None;

            while !shutdown.load(Ordering::Relaxed) {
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
                        tracing::debug!(error = %err, "mDNS recv_from error");
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                };

                if !is_accepting_live(accepting_connections.as_ref()) {
                    continue;
                }
                if !is_allowed_discovery_source(src.ip()) {
                    continue;
                }
                if !matches!(parse_mdns_packet(&buf[..len]), Some(MdnsPacket::Query)) {
                    continue;
                }

                let reply_to_multicast = is_multicast && src.port() == MDNS_PORT;
                let now = Instant::now();
                if reply_to_multicast
                    && last_multicast_reply.is_some_and(|prev| {
                        now.saturating_duration_since(prev) < MDNS_MULTICAST_COOLDOWN
                    })
                {
                    continue;
                }
                if last_reply_by_ip
                    .get(&src.ip())
                    .is_some_and(|prev| now.saturating_duration_since(*prev) < MIN_REPLY_INTERVAL)
                {
                    continue;
                }

                let live_name = resolve_live_display_name(&host_name, display_name.as_ref());
                let live_user_tag = user_tag.read().ok().and_then(|g| g.clone());
                let refresh = cached.as_ref().is_none_or(|c| {
                    c.display_name != live_name
                        || c.user_tag != live_user_tag
                        || now.saturating_duration_since(c.refreshed_at) >= PEER_CACHE_TTL
                });
                if refresh {
                    let live_lan = if is_multicast {
                        discover_local_lan_ips()
                            .into_iter()
                            .next()
                            .unwrap_or_else(|| fallback_lan_ip.clone())
                    } else {
                        fallback_lan_ip.clone()
                    };
                    let rec = MdnsPeerRecord {
                        name: live_name.clone(),
                        ipv4: live_lan,
                        port,
                        velox_id: velox_id.clone(),
                        user_tag: live_user_tag.clone(),
                        os: "windows".to_owned(),
                        mac_address: discover_primary_lan_mac(),
                    };
                    cached = Some(CachedMdnsPayload {
                        refreshed_at: Instant::now(),
                        display_name: live_name,
                        user_tag: live_user_tag,
                        response_packet: build_mdns_response_packet(&rec),
                    });
                }

                if shutdown.load(Ordering::Relaxed) {
                    break;
                }

                if let Some(ref payload) = cached {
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

                    if reply_to_multicast {
                        last_multicast_reply = Some(Instant::now());
                        let dst = SocketAddr::from((MDNS_MULTICAST_V4, MDNS_PORT));
                        let mut sent_any_iface = false;
                        for lan_str in discover_local_lan_ips() {
                            if let Ok(v4) = lan_str.trim().parse::<Ipv4Addr>() {
                                if is_private_lan_ipv4(v4)
                                    && set_ipv4_multicast_if(&socket, v4).is_ok()
                                {
                                    if let Err(err) =
                                        socket.send_to(&payload.response_packet, dst)
                                    {
                                        tracing::debug!(
                                            iface = %v4,
                                            peer = %dst,
                                            error = %err,
                                            "mDNS multicast send_to failed"
                                        );
                                    } else {
                                        sent_any_iface = true;
                                    }
                                }
                            }
                        }
                        if !sent_any_iface {
                            if let Err(err) = socket.send_to(&payload.response_packet, dst) {
                                tracing::debug!(peer = %dst, error = %err, "mDNS send_to failed");
                            }
                        }
                    } else if let Err(err) = socket.send_to(&payload.response_packet, src) {
                        tracing::debug!(peer = %src, error = %err, "mDNS send_to failed");
                    }
                }
            }
        }) {
        Ok(h) => Some(h),
        Err(err) => {
            tracing::warn!(error = %err, "failed to spawn mDNS responder thread");
            None
        }
    };

    (local_addr, handle)
}

#[allow(clippy::too_many_arguments)]
fn start_discovery_responder_inner(
    bind_addr: SocketAddr,
    config: DiscoveryConfig,
    display_name: Option<Arc<RwLock<String>>>,
    accepting_connections: Option<Arc<AtomicBool>>,
    mdns_mode: MdnsBindMode,
    peer_provider: PeerProvider,
    network_provider: NetworkProvider,
) -> Result<DiscoveryHandle, String> {
    start_discovery_responder_with_power_provider(
        bind_addr,
        config,
        display_name,
        accepting_connections,
        mdns_mode,
        peer_provider,
        network_provider,
        Box::new(cached_host_power_telemetry),
    )
}

#[allow(clippy::too_many_arguments)]
fn start_discovery_responder_with_power_provider(
    bind_addr: SocketAddr,
    config: DiscoveryConfig,
    display_name: Option<Arc<RwLock<String>>>,
    accepting_connections: Option<Arc<AtomicBool>>,
    mdns_mode: MdnsBindMode,
    peer_provider: PeerProvider,
    network_provider: NetworkProvider,
    power_provider: PowerProvider,
) -> Result<DiscoveryHandle, String> {
    let socket = match UdpSocket::bind(bind_addr) {
        Ok(sock) => sock,
        Err(err) => {
            tracing::warn!(
                bind_addr = %bind_addr,
                error = %err,
                "Velox UDP discovery responder unavailable; continuing without discovery"
            );
            return Err(format!("failed to bind UDP discovery socket {bind_addr}: {err}"));
        }
    };

    if let Err(err) = socket.set_read_timeout(Some(SOCKET_READ_TIMEOUT)) {
        tracing::warn!(
            bind_addr = %bind_addr,
            error = %err,
            "failed to configure UDP discovery read timeout; continuing without discovery"
        );
        return Err(format!("failed to configure UDP discovery read timeout: {err}"));
    }

    let local_addr = socket.local_addr().unwrap_or(bind_addr);
    let shutdown = Arc::clone(&config.shutdown);
    let shutdown_for_thread = Arc::clone(&shutdown);
    let mdns_display_name = display_name.clone();
    let mdns_accepting = accepting_connections.clone();
    let mdns_host_name = config.host_name.clone();
    let mdns_velox_id = config.velox_id.clone();
    let mdns_user_tag = Arc::clone(&config.user_tag);
    let mdns_lan_ip = config.lan_ip.clone();
    let mdns_port = config.port;
    let mdns_shutdown = Arc::clone(&shutdown);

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

                if !is_accepting_live(accepting_connections.as_ref()) {
                    continue;
                }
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

                let live_name =
                    resolve_live_display_name(&config.host_name, display_name.as_ref());
                let live_user_tag = config.user_tag.read().ok().and_then(|g| g.clone());
                let refresh = cached.as_ref().is_none_or(|c| {
                    c.display_name != live_name
                        || c.user_tag != live_user_tag
                        || now.saturating_duration_since(c.refreshed_at) >= PEER_CACHE_TTL
                });
                if refresh {
                    let (live_lan_ip, live_ts_ip, live_mac) = network_provider();
                    let peers = peer_provider(live_ts_ip.as_deref());
                    let live_power = power_provider();
                    let tailscale_payload = build_discovery_response_json_with_power(
                        &live_name,
                        config.velox_id.as_deref(),
                        live_user_tag.as_deref(),
                        &live_lan_ip,
                        live_ts_ip.as_deref(),
                        live_mac.as_deref(),
                        config.port,
                        &peers,
                        live_power,
                    );
                    // LAN queries receive only this host's endpoint (never full Tailnet inventory).
                    let lan_payload = build_discovery_response_json_with_power(
                        &live_name,
                        config.velox_id.as_deref(),
                        live_user_tag.as_deref(),
                        &live_lan_ip,
                        live_ts_ip.as_deref(),
                        live_mac.as_deref(),
                        config.port,
                        &[],
                        live_power,
                    );
                    cached = Some(CachedPayloads {
                        refreshed_at: Instant::now(),
                        display_name: live_name,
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
            return Err(format!("failed to spawn UDP discovery responder thread: {err}"));
        }
    };

    let (_mdns_local_addr, mdns_thread) = spawn_mdns_responder_thread(
        mdns_mode,
        mdns_host_name,
        mdns_velox_id,
        mdns_user_tag,
        mdns_lan_ip,
        mdns_port,
        mdns_shutdown,
        mdns_display_name,
        mdns_accepting,
    );

    Ok(DiscoveryHandle {
        #[cfg(test)]
        local_addr,
        #[cfg(test)]
        mdns_local_addr: _mdns_local_addr,
        shutdown,
        thread: Some(thread),
        mdns_thread,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, RwLock};
    use std::time::Duration;

    use velox_core::mdns::{build_mdns_query_packet, parse_mdns_packet, MdnsPacket};

    use crate::tray::TailscalePeer;

    use super::{
        build_discovery_response_json, build_discovery_response_json_full,
        build_discovery_response_json_with_velox_id, discover_lan_and_mdns_peers_on_targets,
        discover_primary_lan_mac, is_allowed_discovery_source, is_tailscale_or_loopback_source,
        matches_device_search_query, parse_discovered_name_peer_json,
        parse_discovered_tag_peer_json, resolve_peer_by_user_tag_on_targets,
        start_discovery_responder_inner, DiscoveryConfig, MdnsBindMode, DISCOVERY_MAGIC,
        MAX_RESPONSE_BYTES,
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
            IpAddr::V4(Ipv4Addr::new(100, 64, 0, 10)),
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
                name: "alice\"pc\\1\n\t\x01".to_owned(),
                ip: "100.64.0.11".to_owned(),
                os: "windows".to_owned(),
                online: true,
            },
            TailscalePeer {
                name: "phone-alpha".to_owned(),
                ip: "100.64.0.12".to_owned(),
                os: "android".to_owned(),
                online: false,
            },
        ];

        let raw = build_discovery_response_json(
            "PC-\"FISSO\"\\",
            "192.168.1.3",
            Some("100.64.0.10"),
            47984,
            &peers,
        );
        let text = String::from_utf8(raw).expect("valid utf-8");
        assert!(text.len() <= MAX_RESPONSE_BYTES);
        let ver = crate::updater::APP_VERSION;
        let power_suffix = match super::cached_host_power_telemetry() {
            crate::telemetry::HostPowerTelemetry {
                battery_pct: Some(pct),
                charging,
            } => format!(r#","bat":{pct},"chg":{charging}"#),
            _ => String::new(),
        };
        assert!(text.starts_with(&format!(r#"{{"v":1,"host":{{"name":"PC-\"FISSO\"\\","os":"windows","ip":"100.64.0.10","lan_ip":"192.168.1.3","port":47984,"online":true,"velox":true,"app_version":"{ver}","update_port":47987{power_suffix}}},"peers":["#)));
        assert!(text.contains(r#""name":"alice\"pc\\1\n\t\u0001""#));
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
            format!(r#"{{"v":1,"host":{{"name":"HOST-LAN","os":"windows","ip":"192.168.1.50","lan_ip":"192.168.1.50","port":47984,"online":true,"velox":true,"app_version":"{ver}","update_port":47987{power_suffix}}},"peers":[]}}"#)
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
            "PC-FISSO",
            "192.168.1.3",
            Some("100.64.0.10"),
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
                host_name: "PC-FISSO".to_owned(),
                velox_id: None,
                user_tag: Arc::new(RwLock::new(None)),
                lan_ip: "192.168.1.3".to_owned(),
                tailscale_ip: Some("100.64.0.10".to_owned()),
                port: 47984,
                shutdown: Arc::clone(&shutdown),
            },
            None,
            None,
            MdnsBindMode::Disabled,
            Box::new(|_| {
                vec![
                    TailscalePeer {
                        name: "alice".to_owned(),
                        ip: "100.64.0.11".to_owned(),
                        os: "windows".to_owned(),
                        online: true,
                    },
                    TailscalePeer {
                        name: "phone-alpha".to_owned(),
                        ip: "100.64.0.12".to_owned(),
                        os: "android".to_owned(),
                        online: true,
                    },
                ]
            }),
            Box::new(|| {
                (
                    "192.168.1.3".to_owned(),
                    Some("100.64.0.10".to_owned()),
                    None,
                )
            }),
        )
        .expect("discovery responder should bind loopback ephemeral port");

        assert!(is_tailscale_or_loopback_source(IpAddr::V4(Ipv4Addr::new(
            100, 64, 0, 12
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
        let power_suffix = match super::cached_host_power_telemetry() {
            crate::telemetry::HostPowerTelemetry {
                battery_pct: Some(pct),
                charging,
            } => format!(r#","bat":{pct},"chg":{charging}"#),
            _ => String::new(),
        };
        assert_eq!(
            body,
            format!(r#"{{"v":1,"host":{{"name":"PC-FISSO","os":"windows","ip":"100.64.0.10","lan_ip":"192.168.1.3","port":47984,"online":true,"velox":true,"app_version":"{ver}","update_port":47987{power_suffix}}},"peers":[{{"name":"alice","os":"windows","ip":"100.64.0.11","online":true}},{{"name":"phone-alpha","os":"android","ip":"100.64.0.12","online":true}}]}}"#)
        );

        handle.stop();
    }

    #[test]
    fn discovery_json_advertises_app_version_velox_id_and_user_tag() {
        let with_id = String::from_utf8(build_discovery_response_json_with_velox_id(
            "PC-FISSO",
            Some("VLX-7F3A-9C1B"),
            Some("Alice#12345"),
            "192.168.1.3",
            None,
            47984,
            &[],
        ))
        .expect("valid utf-8");
        assert!(with_id.len() <= MAX_RESPONSE_BYTES);
        assert!(with_id.contains(&format!(r#""app_version":"{}""#, crate::updater::APP_VERSION)));
        assert!(with_id.contains(r#""velox_id":"VLX-7F3A-9C1B""#));
        assert!(with_id.contains(r#""user_tag":"Alice#12345""#));

        let parsed = parse_discovered_tag_peer_json(&with_id, "192.168.1.3")
            .expect("discovery JSON with user_tag must parse");
        assert_eq!(parsed.user_tag, "Alice#12345");
        assert_eq!(parsed.host_name, "PC-FISSO");
        assert_eq!(parsed.velox_id.as_deref(), Some("VLX-7F3A-9C1B"));
        assert_eq!(parsed.ip, "192.168.1.3");
        assert_eq!(parsed.lan_ip.as_deref(), Some("192.168.1.3"));
        assert_eq!(parsed.port, 47984);

        let blank_id = String::from_utf8(build_discovery_response_json_with_velox_id(
            "PC-FISSO",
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
        let tag_slot = Arc::new(RwLock::new(Some("Alice#12345".to_owned())));
        let handle = start_discovery_responder_inner(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            DiscoveryConfig {
                host_name: "STUDIO-PC".to_owned(),
                velox_id: Some("VLX-1234-ABCD".to_owned()),
                user_tag: Arc::clone(&tag_slot),
                lan_ip: "192.168.1.44".to_owned(),
                tailscale_ip: Some("100.64.0.10".to_owned()),
                port: 47984,
                shutdown: Arc::clone(&shutdown),
            },
            None,
            None,
            MdnsBindMode::Disabled,
            Box::new(|_| Vec::new()),
            Box::new(|| {
                (
                    "192.168.1.44".to_owned(),
                    Some("100.64.0.10".to_owned()),
                    None,
                )
            }),
        )
        .expect("bind loopback responder");

        let target_addr = handle.local_addr();
        let found = resolve_peer_by_user_tag_on_targets(
            "alice#12345",
            &[target_addr],
            Duration::from_millis(800),
        )
        .expect("case-insensitive tag lookup must succeed");
        assert_eq!(found.user_tag, "Alice#12345");
        assert_eq!(found.host_name, "STUDIO-PC");
        assert_eq!(found.velox_id.as_deref(), Some("VLX-1234-ABCD"));
        assert_eq!(found.ip, "100.64.0.10");
        assert_eq!(found.lan_ip.as_deref(), Some("192.168.1.44"));

        // Live username update should be served immediately without waiting for PEER_CACHE_TTL.
        *tag_slot.write().expect("lock") = Some("AlicePro#99001".to_owned());
        std::thread::sleep(Duration::from_millis(60));
        let updated = resolve_peer_by_user_tag_on_targets(
            "ALICEPRO#99001",
            &[target_addr],
            Duration::from_millis(800),
        )
        .expect("updated tag must resolve immediately");
        assert_eq!(updated.user_tag, "AlicePro#99001");

        let missing = resolve_peer_by_user_tag_on_targets(
            "Nobody#00001",
            &[target_addr],
            Duration::from_millis(200),
        );
        assert!(missing.is_none());

        handle.stop();
    }

    #[test]
    fn responder_live_display_name_and_accepting_connections_gate_udp_and_mdns() {
        let shutdown = Arc::new(AtomicBool::new(false));
        let display_name = Arc::new(RwLock::new("PC-Fisso-Casa".to_owned()));
        let accepting = Arc::new(AtomicBool::new(true));
        let tag_slot = Arc::new(RwLock::new(Some("Alice#12345".to_owned())));

        let handle = start_discovery_responder_inner(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            DiscoveryConfig {
                host_name: "DESKTOP-RAWOS".to_owned(),
                velox_id: Some("VLX-CAFE-BEEF".to_owned()),
                user_tag: Arc::clone(&tag_slot),
                lan_ip: "192.168.1.44".to_owned(),
                tailscale_ip: None,
                port: 47984,
                shutdown: Arc::clone(&shutdown),
            },
            Some(Arc::clone(&display_name)),
            Some(Arc::clone(&accepting)),
            MdnsBindMode::TestLoopback,
            Box::new(|_| Vec::new()),
            Box::new(|| ("192.168.1.44".to_owned(), None, None)),
        )
        .expect("bind loopback responder with controls + mDNS");

        let udp_addr = handle.local_addr();
        let mdns_addr = handle.mdns_local_addr().expect("mdns loopback addr");
        let client = UdpSocket::bind("127.0.0.1:0").expect("bind test client");
        client
            .set_read_timeout(Some(Duration::from_secs(1)))
            .expect("set timeout");
        let mut resp = [0u8; 2048];

        // 1. UDP VLXDISC1 responds with custom display_name ("PC-Fisso-Casa").
        client
            .send_to(DISCOVERY_MAGIC, udp_addr)
            .expect("send udp probe");
        let (len, _) = client.recv_from(&mut resp).expect("udp reply");
        let parsed = parse_discovered_name_peer_json(
            std::str::from_utf8(&resp[..len]).expect("utf8"),
            "127.0.0.1",
        )
        .expect("parse discovered peer");
        assert_eq!(parsed.name, "PC-Fisso-Casa");
        assert_eq!(parsed.velox_id.as_deref(), Some("VLX-CAFE-BEEF"));
        assert_eq!(parsed.user_tag.as_deref(), Some("Alice#12345"));

        // 2. mDNS responder answers _velox._udp.local. query with same custom display_name.
        let query = build_mdns_query_packet();
        client.send_to(&query, mdns_addr).expect("send mdns query");
        let (mlen, _) = client.recv_from(&mut resp).expect("mdns reply");
        let Some(MdnsPacket::Announcement(mdns_rec)) = parse_mdns_packet(&resp[..mlen]) else {
            panic!("expected valid mDNS announcement");
        };
        assert_eq!(mdns_rec.name, "PC-Fisso-Casa");
        assert_eq!(mdns_rec.ipv4, "192.168.1.44");
        assert_eq!(mdns_rec.port, 47984);
        assert_eq!(mdns_rec.velox_id.as_deref(), Some("VLX-CAFE-BEEF"));
        assert_eq!(mdns_rec.user_tag.as_deref(), Some("Alice#12345"));

        // 3. Hot-updating display_name via RwLock updates BOTH UDP and mDNS immediately!
        *display_name.write().expect("write display_name") = "Workstation Studio 4K".to_owned();
        std::thread::sleep(Duration::from_millis(60));
        client
            .send_to(DISCOVERY_MAGIC, udp_addr)
            .expect("send udp probe after rename");
        let (len2, _) = client.recv_from(&mut resp).expect("udp reply after rename");
        let parsed2 = parse_discovered_name_peer_json(
            std::str::from_utf8(&resp[..len2]).expect("utf8"),
            "127.0.0.1",
        )
        .expect("parse renamed peer");
        assert_eq!(parsed2.name, "Workstation Studio 4K");

        client
            .send_to(&query, mdns_addr)
            .expect("send mdns query after rename");
        let (mlen2, _) = client.recv_from(&mut resp).expect("mdns reply after rename");
        let Some(MdnsPacket::Announcement(mdns_rec2)) = parse_mdns_packet(&resp[..mlen2]) else {
            panic!("expected renamed mDNS announcement");
        };
        assert_eq!(mdns_rec2.name, "Workstation Studio 4K");

        // 4. Simultaneous UDP + mDNS discovery helper deduplicates into a single peer!
        std::thread::sleep(Duration::from_millis(60));
        let discovered = discover_lan_and_mdns_peers_on_targets(
            Duration::from_millis(300),
            &[udp_addr],
            &[mdns_addr],
            &[],
            None,
            &HashSet::new(),
        );
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].name, "Workstation Studio 4K");
        assert_eq!(discovered[0].velox_id.as_deref(), Some("VLX-CAFE-BEEF"));
        assert!(discovered[0].online && discovered[0].velox_ready);

        // 5. Flipping accepting_connections -> false immediately silences BOTH UDP and mDNS.
        accepting.store(false, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(60));
        client
            .set_read_timeout(Some(Duration::from_millis(150)))
            .expect("short timeout");
        client
            .send_to(DISCOVERY_MAGIC, udp_addr)
            .expect("send udp while paused");
        assert!(
            client.recv_from(&mut resp).is_err(),
            "UDP responder must stay silent when accepting_connections == false"
        );
        client
            .send_to(&query, mdns_addr)
            .expect("send mdns while paused");
        assert!(
            client.recv_from(&mut resp).is_err(),
            "mDNS responder must stay silent when accepting_connections == false"
        );

        // 6. Flipping accepting_connections -> true resumes answering immediately!
        accepting.store(true, Ordering::SeqCst);
        client
            .set_read_timeout(Some(Duration::from_secs(1)))
            .expect("restore timeout");
        client
            .send_to(DISCOVERY_MAGIC, udp_addr)
            .expect("send udp after resume");
        let (len3, _) = client.recv_from(&mut resp).expect("udp resumes");
        let parsed3 = parse_discovered_name_peer_json(
            std::str::from_utf8(&resp[..len3]).expect("utf8"),
            "127.0.0.1",
        )
        .expect("parse resumed peer");
        assert_eq!(parsed3.name, "Workstation Studio 4K");

        client
            .send_to(&query, mdns_addr)
            .expect("send mdns after resume");
        let (mlen3, _) = client.recv_from(&mut resp).expect("mdns resumes");
        assert!(matches!(
            parse_mdns_packet(&resp[..mlen3]),
            Some(MdnsPacket::Announcement(r)) if r.name == "Workstation Studio 4K"
        ));

        handle.stop();
    }

    #[test]
    fn device_search_query_matching_supports_empty_case_insensitive_and_multitoken() {
        assert!(matches_device_search_query("", "PC-Fisso-Casa", None));
        assert!(matches_device_search_query("   ", "PC-Fisso-Casa", None));
        assert!(matches_device_search_query(
            "fisso",
            "PC-Fisso-Casa",
            Some("Alice#12345")
        ));
        assert!(matches_device_search_query(
            "pc casa",
            "PC-Fisso-Casa",
            Some("Alice#12345")
        ));
        assert!(matches_device_search_query(
            "12345 casa",
            "PC-Fisso-Casa",
            Some("Alice#12345")
        ));
        assert!(matches_device_search_query(
            "ALICE#12345",
            "PC-Fisso-Casa",
            Some("Alice#12345")
        ));
        assert!(!matches_device_search_query(
            "macbook",
            "PC-Fisso-Casa",
            Some("Alice#12345")
        ));
        assert!(!matches_device_search_query(
            "casa laptop",
            "PC-Fisso-Casa",
            Some("Alice#12345")
        ));

        // Zero-timeout LAN/mDNS probe returns cleanly without blocking.
        assert!(super::discover_lan_and_mdns_peers(Duration::ZERO, &[]).is_empty());
    }

    #[test]
    fn discovery_rejects_public_wan_and_spoofed_loopback_ips_from_lan() {
        // 1. JSON reply claiming public WAN IP 203.0.113.50 from LAN peer 192.168.1.50
        //    must replace `ip` with fallback LAN IP and clear `lan_ip` to None.
        let wan_json = r#"{"v":1,"host":{"name":"SpoofWan","os":"windows","ip":"203.0.113.50","lan_ip":"203.0.113.50","port":47984,"online":true,"velox":true}}"#;
        let peer_wan = parse_discovered_name_peer_json(wan_json, "192.168.1.50")
            .expect("LAN fallback remains valid");
        assert_eq!(peer_wan.ip, "192.168.1.50");
        assert_eq!(peer_wan.lan_ip, None);

        // 2. JSON reply claiming spoofed loopback 127.0.0.1 from non-loopback LAN peer
        //    must reject 127.0.0.1 for both `ip` and `lan_ip`.
        let loopback_spoof_json = r#"{"v":1,"host":{"name":"SpoofLoopback","os":"windows","ip":"127.0.0.1","lan_ip":"127.0.0.1","port":47984,"online":true,"velox":true}}"#;
        let peer_loop = parse_discovered_name_peer_json(loopback_spoof_json, "192.168.1.50")
            .expect("LAN fallback replaces spoofed loopback");
        assert_eq!(peer_loop.ip, "192.168.1.50");
        assert_eq!(peer_loop.lan_ip, None);

        // 3. Disallowed WAN fallback source MUST return None outright.
        assert!(parse_discovered_name_peer_json(wan_json, "203.0.113.50").is_none());

        // 4. Loopback source IS allowed to carry loopback IP (local unit tests / same-host).
        let local_loop = parse_discovered_name_peer_json(loopback_spoof_json, "127.0.0.1")
            .expect("loopback source may report loopback");
        assert_eq!(local_loop.ip, "127.0.0.1");
        assert_eq!(local_loop.lan_ip.as_deref(), Some("127.0.0.1"));

        // 5. mDNS record with WAN IP or spoofed 127.0.0.1 from LAN source falls back to LAN src IP,
        //    and any mDNS record from a WAN source is discarded completely.
        let spoof_wan_rec = velox_core::mdns::MdnsPeerRecord {
            name: "EvilMdns".to_owned(),
            ipv4: "203.0.113.50".to_owned(),
            port: 47984,
            velox_id: Some("VLX-AAAA-1111".to_owned()),
            user_tag: None,
            os: "windows".to_owned(),
            mac_address: Some("aa-bb-cc-dd-ee-ff".to_owned()),
        };
        let mdns_from_lan = super::discovered_name_peer_from_mdns(
            spoof_wan_rec.clone(),
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)),
        )
        .expect("LAN src replaces disallowed WAN A-record");
        assert_eq!(mdns_from_lan.ip, "192.168.1.50");
        assert_eq!(mdns_from_lan.lan_ip.as_deref(), Some("192.168.1.50"));
        assert_eq!(
            mdns_from_lan.mac_address.as_deref(),
            Some("AA:BB:CC:DD:EE:FF")
        );

        let spoof_loop_rec = velox_core::mdns::MdnsPeerRecord {
            ipv4: "127.0.0.1".to_owned(),
            mac_address: Some("01:00:5E:00:00:01".to_owned()),
            ..spoof_wan_rec.clone()
        };
        let mdns_loop_from_lan = super::discovered_name_peer_from_mdns(
            spoof_loop_rec,
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)),
        )
        .expect("LAN src replaces spoofed 127.0.0.1 A-record");
        assert_eq!(mdns_loop_from_lan.ip, "192.168.1.50");
        assert_eq!(mdns_loop_from_lan.lan_ip.as_deref(), Some("192.168.1.50"));
        assert_eq!(mdns_loop_from_lan.mac_address, None);

        assert!(super::discovered_name_peer_from_mdns(
            spoof_wan_rec,
            IpAddr::V4(Ipv4Addr::new(203, 0, 113, 50)),
        )
        .is_none());

        // 6. Sanitization of fallback_host_name and discovery JSON host_name strips Bidi/control chars.
        assert_eq!(
            super::resolve_live_display_name("PC\u{202E}Evil\x07 Casa", None),
            "PCEvil Casa"
        );
        let sanitized_json = String::from_utf8(build_discovery_response_json_with_velox_id(
            "PC\u{202E}Evil\x07 Casa",
            None,
            None,
            "192.168.1.44",
            None,
            47984,
            &[],
        ))
        .expect("utf8");
        assert!(sanitized_json.contains(r#""name":"PCEvil Casa""#));
    }

    #[test]
    fn discovery_advertises_and_parses_valid_lan_mac_and_rejects_invalid_mac() {
        let json_valid = String::from_utf8(build_discovery_response_json_full(
            "GAMING-PC",
            Some("VLX-AAAA-1111"),
            Some("Alice#12345"),
            "192.168.1.44",
            Some("100.64.0.10"),
            Some("02-1a-2b-3c-4d-5e"),
            47984,
            &[],
        ))
        .expect("utf8");
        assert!(json_valid.contains(r#""mac":"02:1A:2B:3C:4D:5E""#));
        let parsed = parse_discovered_name_peer_json(&json_valid, "192.168.1.44")
            .expect("parse peer with mac");
        assert_eq!(parsed.mac_address.as_deref(), Some("02:1A:2B:3C:4D:5E"));

        // Invalid/multicast/broadcast MACs must be omitted from JSON and rejected on parse.
        let json_bad = String::from_utf8(build_discovery_response_json_full(
            "GAMING-PC",
            Some("VLX-AAAA-1111"),
            None,
            "192.168.1.44",
            None,
            Some("FF:FF:FF:FF:FF:FF"),
            47984,
            &[],
        ))
        .expect("utf8");
        assert!(!json_bad.contains(r#""mac""#));

        let spoofed_multicast = r#"{"v":1,"host":{"name":"BadMac","os":"windows","ip":"192.168.1.44","lan_ip":"192.168.1.44","mac":"01:00:5E:00:00:01","port":47984,"online":true,"velox":true}}"#;
        let parsed_bad = parse_discovered_name_peer_json(spoofed_multicast, "192.168.1.44")
            .expect("peer parses without bad mac");
        assert_eq!(parsed_bad.mac_address, None);

        // Non-private IPs must return None immediately from discover_lan_mac_via_arp.
        assert_eq!(super::discover_lan_mac_via_arp("127.0.0.1"), None);
        assert_eq!(super::discover_lan_mac_via_arp("8.8.8.8"), None);
        assert_eq!(super::discover_lan_mac_via_arp("100.64.0.10"), None);
        assert_eq!(super::discover_lan_mac_via_arp("not-an-ip"), None);

        // select_primary_lan_mac strictly prioritizes wired Ethernet over Wi-Fi even if Wi-Fi is first.
        let mixed = vec![
            crate::LocalLanInterface {
                ip: Ipv4Addr::new(192, 168, 1, 20),
                prefix_len: 24,
                mac_address: Some("10:20:30:40:50:60".to_owned()),
                is_ethernet: false,
            },
            crate::LocalLanInterface {
                ip: Ipv4Addr::new(192, 168, 1, 10),
                prefix_len: 24,
                mac_address: Some("aa-bb-cc-dd-ee-ff".to_owned()),
                is_ethernet: true,
            },
        ];
        assert_eq!(
            super::select_primary_lan_mac(&mixed).as_deref(),
            Some("AA:BB:CC:DD:EE:FF")
        );
        // Falls back to Wi-Fi when no Ethernet adapter carries a valid unicast MAC.
        let wifi_only = vec![
            crate::LocalLanInterface {
                ip: Ipv4Addr::new(192, 168, 1, 10),
                prefix_len: 24,
                mac_address: Some("01:00:5E:00:00:01".to_owned()),
                is_ethernet: true,
            },
            crate::LocalLanInterface {
                ip: Ipv4Addr::new(192, 168, 1, 20),
                prefix_len: 24,
                mac_address: Some("10:20:30:40:50:60".to_owned()),
                is_ethernet: false,
            },
        ];
        assert_eq!(
            super::select_primary_lan_mac(&wifi_only).as_deref(),
            Some("10:20:30:40:50:60")
        );

        // On Windows hosts with an active private LAN interface, discover_primary_lan_mac resolves a valid unicast MAC.
        #[cfg(windows)]
        {
            if let Some(mac) = discover_primary_lan_mac() {
                assert!(
                    velox_core::wol::normalize_mac_address(&mac).is_some(),
                    "discover_primary_lan_mac returned non-normalized MAC {mac:?}"
                );
            }
        }
    }

    #[test]
    fn per_interface_bound_sockets_discover_udp_peers_and_tags_without_regression() {
        let shutdown = Arc::new(AtomicBool::new(false));
        let display_name = Arc::new(RwLock::new("NIC-Bound-PC".to_owned()));
        let accepting = Arc::new(AtomicBool::new(true));
        let tag_slot = Arc::new(RwLock::new(Some("MultiNic#77123".to_owned())));

        let handle = start_discovery_responder_inner(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            DiscoveryConfig {
                host_name: "NIC-Bound-PC".to_owned(),
                velox_id: Some("VLX-9988-7766".to_owned()),
                user_tag: Arc::clone(&tag_slot),
                lan_ip: "192.168.50.10".to_owned(),
                tailscale_ip: None,
                port: 47984,
                shutdown: Arc::clone(&shutdown),
            },
            Some(Arc::clone(&display_name)),
            Some(Arc::clone(&accepting)),
            MdnsBindMode::Disabled,
            Box::new(|_| Vec::new()),
            Box::new(|| ("192.168.50.10".to_owned(), None, None)),
        )
        .expect("bind loopback responder");

        let target_addr = handle.local_addr();

        // 1. Pure loopback per-NIC socket test (deterministic even if live Velox hosts exist on LAN):
        //    with empty `mdns_targets`, per-NIC bound socket still sends `VLXDISC1` and deduplicates.
        let discovered_loopback = discover_lan_and_mdns_peers_on_targets(
            Duration::from_millis(250),
            &[target_addr],
            &[],
            &[(Ipv4Addr::LOCALHOST, 8)],
            None,
            &HashSet::new(),
        );
        assert_eq!(discovered_loopback.len(), 1);
        assert_eq!(discovered_loopback[0].name, "NIC-Bound-PC");
        assert_eq!(
            discovered_loopback[0].user_tag.as_deref(),
            Some("MultiNic#77123")
        );
        assert!(discovered_loopback[0].velox_ready && discovered_loopback[0].online);

        // 2. Also include real local private NIC IPs to verify multi-NIC binding + SO_BROADCAST
        //    never fails/panics and never duplicates our target responder.
        let mut ifaces = vec![(Ipv4Addr::LOCALHOST, 8u8)];
        for (v4, prefix) in crate::discover_local_lan_ifaces() {
            if super::is_private_lan_ipv4(v4) {
                ifaces.push((v4, prefix));
                break;
            }
        }
        let discovered_multi = discover_lan_and_mdns_peers_on_targets(
            Duration::from_millis(250),
            &[target_addr],
            &[],
            &ifaces,
            None,
            &HashSet::new(),
        );
        let matches: Vec<_> = discovered_multi
            .iter()
            .filter(|p| p.velox_id.as_deref() == Some("VLX-9988-7766"))
            .collect();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].name, "NIC-Bound-PC");

        // 3. `resolve_peer_by_user_tag_on_targets_with_ifaces` resolves tags across per-NIC sockets.
        let resolved = super::resolve_peer_by_user_tag_on_targets_with_ifaces(
            "multinic#77123",
            &[target_addr],
            &ifaces,
            Duration::from_millis(600),
        )
        .expect("per-interface tag resolution must succeed");
        assert_eq!(resolved.user_tag, "MultiNic#77123");
        assert_eq!(resolved.host_name, "NIC-Bound-PC");
        assert_eq!(resolved.velox_id.as_deref(), Some("VLX-9988-7766"));

        handle.stop();
    }

    #[test]
    fn compute_subnet_broadcast_handles_common_cidrs_and_edge_cases() {
        use super::compute_subnet_broadcast;

        assert_eq!(
            compute_subnet_broadcast(Ipv4Addr::new(192, 168, 1, 42), 24),
            Ipv4Addr::new(192, 168, 1, 255)
        );
        assert_eq!(
            compute_subnet_broadcast(Ipv4Addr::new(10, 20, 33, 5), 22),
            Ipv4Addr::new(10, 20, 35, 255)
        );
        assert_eq!(
            compute_subnet_broadcast(Ipv4Addr::new(172, 16, 4, 10), 23),
            Ipv4Addr::new(172, 16, 5, 255)
        );
        assert_eq!(
            compute_subnet_broadcast(Ipv4Addr::new(172, 16, 5, 10), 16),
            Ipv4Addr::new(172, 16, 255, 255)
        );
        assert_eq!(
            compute_subnet_broadcast(Ipv4Addr::new(192, 168, 1, 42), 0),
            Ipv4Addr::BROADCAST
        );
        assert_eq!(
            compute_subnet_broadcast(Ipv4Addr::new(192, 168, 1, 42), 31),
            Ipv4Addr::new(192, 168, 1, 43)
        );
        assert_eq!(
            compute_subnet_broadcast(Ipv4Addr::new(192, 168, 1, 42), 32),
            Ipv4Addr::new(192, 168, 1, 42)
        );
        // Prefix > 32 saturates safely without shift overflow.
        assert_eq!(
            compute_subnet_broadcast(Ipv4Addr::new(10, 0, 0, 7), 64),
            Ipv4Addr::new(10, 0, 0, 7)
        );
    }

    #[test]
    fn discover_local_lan_ifaces_returns_valid_deduped_private_lan_entries() {
        let ifaces = crate::discover_local_lan_ifaces();
        assert!(ifaces.len() <= 8, "LAN interface enumeration must cap at 8");
        let mut seen = HashSet::new();
        for (ip, prefix) in ifaces {
            assert!(seen.insert(ip), "duplicate LAN interface {ip}");
            assert!(
                super::is_private_lan_ipv4(ip),
                "expected RFC1918 private LAN IP, got {ip}"
            );
            assert!(
                (1..=30).contains(&prefix),
                "expected prefix length in 1..=30, got {prefix} for {ip}"
            );
        }
    }

    #[test]
    fn discovery_roundtrip_advertises_and_parses_battery_charging_and_rtt_ms() {
        use crate::telemetry::HostPowerTelemetry;

        // 1. Desktop PC (battery_pct: None) omits `"bat"` and `"chg"` completely.
        let desktop_json = String::from_utf8(super::build_discovery_response_json_with_power(
            "DESKTOP-NO-BAT",
            Some("VLX-DESK-0001"),
            None,
            "192.168.1.20",
            None,
            None,
            47984,
            &[],
            HostPowerTelemetry {
                battery_pct: None,
                charging: true,
            },
        ))
        .expect("utf8");
        assert!(!desktop_json.contains(r#""bat""#));
        assert!(!desktop_json.contains(r#""chg""#));
        let parsed_desktop =
            parse_discovered_name_peer_json(&desktop_json, "192.168.1.20").expect("desktop peer");
        assert_eq!(parsed_desktop.battery_pct, None);
        assert!(!parsed_desktop.charging);
        assert_eq!(parsed_desktop.rtt_ms, None);

        // 2. Out-of-range `"bat"` (> 100) is sanitized to None.
        let bogus_bat = r#"{"v":1,"host":{"name":"BadBat","os":"windows","ip":"192.168.1.21","lan_ip":"192.168.1.21","port":47984,"online":true,"velox":true,"bat":150,"chg":true}}"#;
        let parsed_bad = parse_discovered_name_peer_json(bogus_bat, "192.168.1.21").expect("peer");
        assert_eq!(parsed_bad.battery_pct, None);
        assert!(parsed_bad.charging);

        // 3. Real loopback responder with battery + charging -> UDP discovery populates bat/chg + rtt_ms!
        let shutdown = Arc::new(AtomicBool::new(false));
        let handle = super::start_discovery_responder_with_power_provider(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            DiscoveryConfig {
                host_name: "LAPTOP-STUDIO".to_owned(),
                velox_id: Some("VLX-BATT-7801".to_owned()),
                user_tag: Arc::new(RwLock::new(Some("Laptop#54321".to_owned()))),
                lan_ip: "192.168.1.88".to_owned(),
                tailscale_ip: None,
                port: 47984,
                shutdown: Arc::clone(&shutdown),
            },
            None,
            None,
            MdnsBindMode::TestLoopback,
            Box::new(|_| Vec::new()),
            Box::new(|| ("192.168.1.88".to_owned(), None, None)),
            Box::new(|| HostPowerTelemetry {
                battery_pct: Some(78),
                charging: true,
            }),
        )
        .expect("bind loopback responder with battery telemetry");

        let udp_addr = handle.local_addr();
        let mdns_addr = handle.mdns_local_addr().expect("mdns loopback addr");

        // UDP probe must populate battery_pct = Some(78), charging = true, and rtt_ms = Some(_).
        let udp_peers = discover_lan_and_mdns_peers_on_targets(
            Duration::from_millis(250),
            &[udp_addr],
            &[],
            &[],
            None,
            &HashSet::new(),
        );
        assert_eq!(udp_peers.len(), 1);
        assert_eq!(udp_peers[0].name, "LAPTOP-STUDIO");
        assert_eq!(udp_peers[0].battery_pct, Some(78));
        assert!(udp_peers[0].charging);
        assert!(
            udp_peers[0].rtt_ms.is_some_and(|ms| ms < 500),
            "expected measured loopback rtt_ms < 500, got {:?}",
            udp_peers[0].rtt_ms
        );

        // Pure mDNS query (no UDP VLXDISC1 probe) must leave rtt_ms = None.
        let mdns_only_peers = discover_lan_and_mdns_peers_on_targets(
            Duration::from_millis(250),
            &[],
            &[mdns_addr],
            &[],
            None,
            &HashSet::new(),
        );
        assert_eq!(mdns_only_peers.len(), 1);
        assert_eq!(mdns_only_peers[0].rtt_ms, None);
        assert_eq!(mdns_only_peers[0].battery_pct, None);

        handle.stop();
    }
}
