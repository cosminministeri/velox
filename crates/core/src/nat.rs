use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

pub const DEFAULT_STUN_SERVERS: &[&str] = &[
    "stun.l.google.com:19302",
    "stun.cloudflare.com:3478",
];

const STUN_HEADER_LEN: usize = 20;
const STUN_BINDING_REQUEST: u16 = 0x0001;
const STUN_BINDING_SUCCESS_RESPONSE: u16 = 0x0101;
const STUN_MAGIC_COOKIE: u32 = 0x2112_A442;
const STUN_MAGIC_COOKIE_BYTES: [u8; 4] = STUN_MAGIC_COOKIE.to_be_bytes();
const STUN_ATTR_MAPPED_ADDRESS: u16 = 0x0001;
const STUN_ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;
const STUN_FAMILY_IPV4: u8 = 0x01;
const STUN_FAMILY_IPV6: u8 = 0x02;
const STUN_MAX_RESPONSE_BYTES: usize = 1500;
const STUN_MAX_RESOLVED_TARGETS: usize = 4;

const SSDP_MULTICAST_ADDR: &str = "239.255.255.250:1900";
const SSDP_SEARCH_TARGETS: &[&str] = &[
    "urn:schemas-upnp-org:service:WANIPConnection:1",
    "urn:schemas-upnp-org:service:WANPPPConnection:1",
    "urn:schemas-upnp-org:device:InternetGatewayDevice:1",
];
const UPNP_ALLOWED_SERVICE_TYPES: &[&str] = &[
    "urn:schemas-upnp-org:service:WANIPConnection:2",
    "urn:schemas-upnp-org:service:WANIPConnection:1",
    "urn:schemas-upnp-org:service:WANPPPConnection:1",
];
const UPNP_MAX_HTTP_RESPONSE_BYTES: usize = 64 * 1024;
const UPNP_MAX_URL_BYTES: usize = 1024;
const UPNP_MAX_DISCOVERED_LOCATIONS: usize = 8;

struct SocketReadTimeoutGuard<'a> {
    socket: &'a UdpSocket,
    previous: Option<Duration>,
}

impl Drop for SocketReadTimeoutGuard<'_> {
    fn drop(&mut self) {
        let _ = self.socket.set_read_timeout(self.previous);
    }
}

fn is_transient_udp_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::WouldBlock
            | ErrorKind::TimedOut
            | ErrorKind::Interrupted
            | ErrorKind::ConnectionReset
    ) || matches!(err.raw_os_error(), Some(10040 | 10054))
}

fn build_stun_binding_request(txid: &[u8; 12]) -> [u8; STUN_HEADER_LEN] {
    let mut pkt = [0u8; STUN_HEADER_LEN];
    pkt[0..2].copy_from_slice(&STUN_BINDING_REQUEST.to_be_bytes());
    pkt[2..4].copy_from_slice(&0u16.to_be_bytes());
    pkt[4..8].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
    pkt[8..20].copy_from_slice(txid);
    pkt
}

/// Generates a fresh 12-byte CSPRNG transaction ID and an RFC 5389 20-byte STUN Binding Request.
pub fn build_stun_binding_request_packet() -> Result<([u8; 12], [u8; 20]), String> {
    let mut txid = [0u8; 12];
    getrandom::getrandom(&mut txid)
        .map_err(|e| format!("failed to generate STUN transaction ID: {e}"))?;
    let pkt = build_stun_binding_request(&txid);
    Ok((txid, pkt))
}

/// Parses an RFC 5389 STUN Binding Success Response packet and validates its transaction ID.
pub fn parse_stun_binding_response_packet(
    packet: &[u8],
    expected_txid: &[u8; 12],
) -> Result<SocketAddr, String> {
    parse_stun_binding_response(packet, expected_txid)
}

/// Returns `true` iff `data` has an RFC 5389 STUN Binding Request header (`0x0001` + magic cookie).
pub fn is_stun_binding_request(data: &[u8]) -> bool {
    data.len() >= STUN_HEADER_LEN
        && data[0..2] == [0x00, 0x01]
        && data[4..8] == STUN_MAGIC_COOKIE_BYTES
}

/// Returns `true` iff `data` has an RFC 5389 STUN Binding Success header (`0x0101` + magic cookie).
pub fn is_stun_binding_success(data: &[u8]) -> bool {
    data.len() >= STUN_HEADER_LEN
        && data[0..2] == [0x01, 0x01]
        && data[4..8] == STUN_MAGIC_COOKIE_BYTES
}

fn parse_stun_xor_mapped_address(value: &[u8], txid: &[u8; 12]) -> Result<SocketAddr, String> {
    if value.len() < 4 {
        return Err("STUN XOR-MAPPED-ADDRESS too short".to_owned());
    }
    let family = value[1];
    let xport = u16::from_be_bytes([value[2], value[3]]);
    let port = xport ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
    if port == 0 {
        return Err("STUN XOR-MAPPED-ADDRESS port is zero".to_owned());
    }
    match family {
        STUN_FAMILY_IPV4 => {
            if value.len() != 8 {
                return Err("invalid STUN IPv4 XOR-MAPPED-ADDRESS length".to_owned());
            }
            let xip = u32::from_be_bytes([value[4], value[5], value[6], value[7]]);
            let ip = Ipv4Addr::from(xip ^ STUN_MAGIC_COOKIE);
            Ok(SocketAddr::new(IpAddr::V4(ip), port))
        }
        STUN_FAMILY_IPV6 => {
            if value.len() != 20 {
                return Err("invalid STUN IPv6 XOR-MAPPED-ADDRESS length".to_owned());
            }
            let mut mask = [0u8; 16];
            mask[0..4].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
            mask[4..16].copy_from_slice(txid);
            let mut octets = [0u8; 16];
            for (dst, (&raw, &m)) in octets
                .iter_mut()
                .zip(value[4..20].iter().zip(mask.iter()))
            {
                *dst = raw ^ m;
            }
            Ok(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port))
        }
        other => Err(format!("unsupported STUN address family 0x{other:02x}")),
    }
}

fn parse_stun_mapped_address(value: &[u8]) -> Result<SocketAddr, String> {
    if value.len() < 4 {
        return Err("STUN MAPPED-ADDRESS too short".to_owned());
    }
    let family = value[1];
    let port = u16::from_be_bytes([value[2], value[3]]);
    if port == 0 {
        return Err("STUN MAPPED-ADDRESS port is zero".to_owned());
    }
    match family {
        STUN_FAMILY_IPV4 => {
            if value.len() != 8 {
                return Err("invalid STUN IPv4 MAPPED-ADDRESS length".to_owned());
            }
            let ip = Ipv4Addr::new(value[4], value[5], value[6], value[7]);
            Ok(SocketAddr::new(IpAddr::V4(ip), port))
        }
        STUN_FAMILY_IPV6 => {
            if value.len() != 20 {
                return Err("invalid STUN IPv6 MAPPED-ADDRESS length".to_owned());
            }
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&value[4..20]);
            Ok(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port))
        }
        other => Err(format!("unsupported STUN address family 0x{other:02x}")),
    }
}

fn parse_stun_binding_response(packet: &[u8], expected_txid: &[u8; 12]) -> Result<SocketAddr, String> {
    if packet.len() < STUN_HEADER_LEN {
        return Err("STUN packet shorter than 20-byte header".to_owned());
    }
    if (packet[0] & 0xC0) != 0 {
        return Err("not a STUN packet (top 2 bits non-zero)".to_owned());
    }
    let msg_type = u16::from_be_bytes([packet[0], packet[1]]);
    if msg_type != STUN_BINDING_SUCCESS_RESPONSE {
        return Err(format!("unexpected STUN message type 0x{msg_type:04x}"));
    }
    let msg_len = usize::from(u16::from_be_bytes([packet[2], packet[3]]));
    if !msg_len.is_multiple_of(4) {
        return Err("STUN message length not 4-byte aligned".to_owned());
    }
    let end = STUN_HEADER_LEN
        .checked_add(msg_len)
        .ok_or_else(|| "STUN message length overflow".to_owned())?;
    if end > packet.len() {
        return Err("STUN packet truncated".to_owned());
    }
    let cookie = u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]);
    if cookie != STUN_MAGIC_COOKIE {
        return Err("STUN magic cookie mismatch".to_owned());
    }
    if &packet[8..20] != expected_txid {
        return Err("STUN transaction ID mismatch".to_owned());
    }

    let mut xor_mapped: Option<SocketAddr> = None;
    let mut mapped: Option<SocketAddr> = None;
    let mut offset = STUN_HEADER_LEN;

    while offset < end {
        if end - offset < 4 {
            return Err("truncated STUN attribute header".to_owned());
        }
        let attr_type = u16::from_be_bytes([packet[offset], packet[offset + 1]]);
        let attr_len = usize::from(u16::from_be_bytes([packet[offset + 2], packet[offset + 3]]));
        let value_start = offset + 4;
        let value_end = value_start
            .checked_add(attr_len)
            .ok_or_else(|| "STUN attribute length overflow".to_owned())?;
        if value_end > end {
            return Err("truncated STUN attribute value".to_owned());
        }
        let value = &packet[value_start..value_end];
        match attr_type {
            STUN_ATTR_XOR_MAPPED_ADDRESS => {
                if let Ok(addr) = parse_stun_xor_mapped_address(value, expected_txid) {
                    xor_mapped = Some(addr);
                }
            }
            STUN_ATTR_MAPPED_ADDRESS => {
                if let Ok(addr) = parse_stun_mapped_address(value) {
                    mapped = Some(addr);
                }
            }
            _ => {}
        }
        let padded_len = (attr_len + 3) & !3;
        offset = value_start
            .checked_add(padded_len)
            .ok_or_else(|| "STUN attribute padding overflow".to_owned())?;
    }

    xor_mapped
        .or(mapped)
        .ok_or_else(|| "STUN response missing XOR-MAPPED-ADDRESS / MAPPED-ADDRESS".to_owned())
}

/// Discovers the public NAT-mapped `SocketAddr` using RFC 5389 STUN Binding Requests on an
/// existing UDP socket (preserving the exact NAT port mapping for hole-punching / QUIC reuse).
/// Observed NAT mapping behavior across two distinct STUN servers on the same local UDP socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NatBehavior {
    /// Same external `ip:port` returned by two distinct STUN servers (Cone / Endpoint-Independent NAT).
    EndpointIndependent,
    /// Different external `ip:port` returned across STUN servers (Symmetric / Port-Shifting NAT).
    Symmetric,
    /// Only one STUN server replied within the probe window.
    Unknown,
}

/// Returns a bounded list of UDP punch targets around `base`: `base` first, followed by
/// sequential neighbor ports `+1..=+4` and `-1..=-2` (strictly non-zero, clamped to `1..=65535`,
/// deduplicated). Helps penetrate sequential port-shifting NATs without amplification.
pub fn punch_neighbor_targets(base: SocketAddr) -> Vec<SocketAddr> {
    let mut out = Vec::with_capacity(7);
    let base_port = base.port();
    if base_port == 0 {
        return out;
    }
    out.push(base);
    for delta in [1i32, 2, 3, 4, -1, -2] {
        let candidate = i32::from(base_port) + delta;
        if (1..=65_535).contains(&candidate) {
            let addr = SocketAddr::new(base.ip(), candidate as u16);
            if !out.contains(&addr) {
                out.push(addr);
            }
        }
    }
    out
}

/// Probes the public NAT-mapped `SocketAddr` AND NAT mapping behavior (`EndpointIndependent` vs
/// `Symmetric`) on an existing bound UDP socket by querying up to two distinct STUN servers.
pub fn probe_nat_behavior_on_socket(
    socket: &UdpSocket,
    stun_servers: &[&str],
    timeout: Duration,
) -> Result<(SocketAddr, NatBehavior), String> {
    if timeout.is_zero() {
        return Err("STUN timeout must be greater than zero".to_owned());
    }
    if stun_servers.is_empty() {
        return Err("STUN server list must not be empty".to_owned());
    }

    let local_is_v6 = socket
        .local_addr()
        .map_err(|e| format!("failed to inspect local UDP socket address: {e}"))?
        .is_ipv6();

    let mut targets: Vec<(SocketAddr, [u8; 12])> = Vec::new();
    let mut seen: HashSet<SocketAddr> = HashSet::new();
    for server in stun_servers {
        let trimmed = server.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(addrs) = trimmed.to_socket_addrs() {
            let mut per_server = 0usize;
            for addr in addrs {
                if addr.is_ipv6() != local_is_v6 || addr.port() == 0 {
                    continue;
                }
                if seen.insert(addr) {
                    let mut txid = [0u8; 12];
                    getrandom::getrandom(&mut txid)
                        .map_err(|e| format!("failed to generate STUN transaction ID: {e}"))?;
                    targets.push((addr, txid));
                    per_server += 1;
                    if per_server >= 2 || targets.len() >= STUN_MAX_RESOLVED_TARGETS {
                        break;
                    }
                }
            }
        }
        if targets.len() >= STUN_MAX_RESOLVED_TARGETS {
            break;
        }
    }

    if targets.is_empty() {
        return Err("failed to resolve any STUN server matching socket IP family".to_owned());
    }

    let prev_timeout = socket.read_timeout().ok().flatten();
    let _restore = SocketReadTimeoutGuard {
        socket,
        previous: prev_timeout,
    };

    let mut sent_any = false;
    for (target, txid) in &targets {
        let req = build_stun_binding_request(txid);
        if socket.send_to(&req, *target).is_ok() {
            sent_any = true;
        }
    }
    if !sent_any {
        return Err("failed to send STUN binding request to any server".to_owned());
    }

    let start = Instant::now();
    let deadline = start
        .checked_add(timeout)
        .ok_or_else(|| "STUN timeout overflow".to_owned())?;
    let retry_at = start + (timeout / 2);
    let mut retried = timeout < Duration::from_millis(200);
    let mut buf = [0u8; STUN_MAX_RESPONSE_BYTES];
    let mut first_reply: Option<(SocketAddr, SocketAddr)> = None;
    let mut second_deadline: Option<Instant> = None;

    loop {
        let now = Instant::now();
        let active_deadline = match second_deadline {
            Some(sd) => sd.min(deadline),
            None => deadline,
        };
        if now >= active_deadline {
            if let Some((_, mapped)) = first_reply {
                return Ok((mapped, NatBehavior::Unknown));
            }
            return Err(format!("STUN discovery timed out after {timeout:?}"));
        }
        if first_reply.is_none() && !retried && now >= retry_at {
            for (target, txid) in &targets {
                let req = build_stun_binding_request(txid);
                let _ = socket.send_to(&req, *target);
            }
            retried = true;
        }

        let remaining = active_deadline.saturating_duration_since(now);
        let slice = remaining.min(Duration::from_millis(120));
        let _ = socket.set_read_timeout(Some(slice));

        match socket.recv_from(&mut buf) {
            Ok((len, src)) => {
                for (target, txid) in &targets {
                    if *target != src {
                        continue;
                    }
                    if let Ok(mapped) = parse_stun_binding_response(&buf[..len], txid) {
                        match first_reply {
                            None => {
                                let has_other_server = targets.iter().any(|(t, _)| t.ip() != src.ip() || t.port() != src.port());
                                if !has_other_server {
                                    return Ok((mapped, NatBehavior::Unknown));
                                }
                                first_reply = Some((src, mapped));
                                second_deadline = Some(Instant::now() + Duration::from_millis(250));
                            }
                            Some((first_src, first_mapped)) => {
                                if src != first_src {
                                    let behavior = if mapped == first_mapped {
                                        NatBehavior::EndpointIndependent
                                    } else {
                                        NatBehavior::Symmetric
                                    };
                                    return Ok((first_mapped, behavior));
                                }
                            }
                        }
                    }
                }
            }
            Err(err) if is_transient_udp_error(&err) => {
                if err.kind() == ErrorKind::WouldBlock {
                    std::thread::sleep(Duration::from_millis(5).min(remaining));
                }
            }
            Err(err) => {
                if let Some((_, mapped)) = first_reply {
                    return Ok((mapped, NatBehavior::Unknown));
                }
                return Err(format!("STUN UDP receive failed: {err}"));
            }
        }
    }
}

pub fn discover_public_endpoint_on_socket(
    socket: &UdpSocket,
    stun_servers: &[&str],
    timeout: Duration,
) -> Result<SocketAddr, String> {
    probe_nat_behavior_on_socket(socket, stun_servers, timeout).map(|(addr, _)| addr)
}

/// Discovers the public NAT-mapped `SocketAddr` by binding an IPv4 UDP socket on
/// `bind_local_port` (or an ephemeral port if `None`) and querying [`DEFAULT_STUN_SERVERS`].
pub fn discover_public_endpoint_stun(
    bind_local_port: Option<u16>,
    timeout: Duration,
) -> Result<SocketAddr, String> {
    let local_port = bind_local_port.unwrap_or(0);
    let socket = UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, local_port)))
        .map_err(|e| format!("failed to bind STUN UDP socket on port {local_port}: {e}"))?;
    discover_public_endpoint_on_socket(&socket, DEFAULT_STUN_SERVERS, timeout)
}

fn is_global_unicast_ipv6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    let is_ula = (s[0] & 0xfe00) == 0xfc00;
    let is_link_local = (s[0] & 0xffc0) == 0xfe80;
    let is_site_local = (s[0] & 0xffc0) == 0xfec0;
    let is_v4_mapped = ip.to_ipv4_mapped().is_some();
    !ip.is_unspecified()
        && !ip.is_loopback()
        && !ip.is_multicast()
        && !is_ula
        && !is_link_local
        && !is_site_local
        && !is_v4_mapped
        && (s[0] & 0xe000) == 0x2000
}

/// Discovers a globally routable IPv6 endpoint (`SocketAddr::V6`) by binding `[::]:0` and
/// querying `stun_servers` via RFC 5389 STUN, returning both the external IPv6 endpoint and the
/// bound `[::]:P` socket so callers can reuse the exact punched port through RFC 6092 stateful
/// IPv6 firewalls.
pub fn discover_public_ipv6_endpoint_stun_with_socket(
    stun_servers: &[&str],
    timeout: Duration,
) -> Result<(SocketAddr, UdpSocket), String> {
    let socket = UdpSocket::bind(SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)))
        .map_err(|e| format!("failed to bind IPv6 STUN UDP socket [::]:0: {e}"))?;
    let mapped = discover_public_endpoint_on_socket(&socket, stun_servers, timeout)?;
    match mapped {
        SocketAddr::V6(v6) if is_global_unicast_ipv6(*v6.ip()) && v6.port() != 0 => {
            Ok((SocketAddr::V6(v6), socket))
        }
        other => Err(format!(
            "STUN IPv6 returned non-global endpoint {other} (requires global unicast IPv6)"
        )),
    }
}

/// Discovers a globally routable IPv6 endpoint (`SocketAddr::V6`) by binding `[::]:0` and
/// querying `stun_servers` via RFC 5389 STUN. Rejects IPv4, loopback (`::1`), link-local
/// (`fe80::/10`), ULA (`fc00::/7`), IPv4-mapped (`::ffff:0:0/96`), and multicast endpoints.
pub fn discover_public_ipv6_endpoint_stun(
    stun_servers: &[&str],
    timeout: Duration,
) -> Result<SocketAddr, String> {
    discover_public_ipv6_endpoint_stun_with_socket(stun_servers, timeout).map(|(addr, _)| addr)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpnpMapping {
    pub control_url: String,
    pub service_type: String,
    pub external_port: u16,
    pub internal_ip: String,
    pub internal_port: u16,
    pub external_ip: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedUpnpUrl {
    ip: Ipv4Addr,
    port: u16,
    path: String,
}

impl ParsedUpnpUrl {
    fn to_url_string(&self) -> String {
        format!("http://{}:{}{}", self.ip, self.port, self.path)
    }
}

fn is_rfc1918_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168)
}

fn strip_http_prefix_ci(s: &str) -> Option<&str> {
    let prefix = s.as_bytes().get(..7)?;
    if prefix.eq_ignore_ascii_case(b"http://") {
        s.get(7..)
    } else {
        None
    }
}

fn parse_and_validate_upnp_url(raw_url: &str) -> Result<ParsedUpnpUrl, String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.len() > UPNP_MAX_URL_BYTES {
        return Err("UPnP URL is empty or exceeds size limit".to_owned());
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '@' | '#'))
    {
        return Err("UPnP URL contains disallowed characters".to_owned());
    }
    let Some(rest) = strip_http_prefix_ci(trimmed) else {
        return Err("UPnP URL must use plain http:// scheme".to_owned());
    };
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('?') {
        return Err("UPnP URL has invalid authority".to_owned());
    }

    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => {
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return Err("UPnP URL has invalid port".to_owned());
            }
            let parsed_port = p
                .parse::<u16>()
                .map_err(|_| "UPnP URL port out of range".to_owned())?;
            if parsed_port == 0 {
                return Err("UPnP URL port must be non-zero".to_owned());
            }
            (h, parsed_port)
        }
        None => (authority, 80),
    };

    let ip: Ipv4Addr = host
        .parse()
        .map_err(|_| "UPnP URL host must be an IPv4 literal".to_owned())?;
    if !is_rfc1918_ipv4(ip) {
        return Err(format!(
            "UPnP URL IP {ip} rejected by SSRF policy (only RFC1918 private IPv4 allowed)"
        ));
    }

    Ok(ParsedUpnpUrl {
        ip,
        port,
        path: path.to_owned(),
    })
}

fn resolve_upnp_control_url(
    raw_control_url: &str,
    base: &ParsedUpnpUrl,
) -> Result<ParsedUpnpUrl, String> {
    let cleaned = raw_control_url.trim().replace("&amp;", "&");
    if cleaned.is_empty() {
        return Err("UPnP controlURL is empty".to_owned());
    }
    let candidate = if strip_http_prefix_ci(&cleaned).is_some() {
        parse_and_validate_upnp_url(&cleaned)?
    } else if cleaned.contains("://") {
        return Err("UPnP controlURL uses disallowed scheme".to_owned());
    } else if cleaned.starts_with('/') {
        parse_and_validate_upnp_url(&format!("http://{}:{}{cleaned}", base.ip, base.port))?
    } else {
        let base_dir = match base.path.rfind('/') {
            Some(idx) => &base.path[..=idx],
            None => "/",
        };
        parse_and_validate_upnp_url(&format!(
            "http://{}:{}{base_dir}{cleaned}",
            base.ip, base.port
        ))?
    };

    if candidate.ip != base.ip {
        return Err(format!(
            "UPnP controlURL IP {} does not match gateway IP {}",
            candidate.ip, base.ip
        ));
    }
    Ok(candidate)
}

fn xml_local_tag_name(tag_token: &str) -> &str {
    match tag_token.rsplit_once(':') {
        Some((_, local)) => local,
        None => tag_token,
    }
}

fn find_xml_tag_blocks<'a>(xml: &'a str, target_tag: &str) -> Vec<&'a str> {
    let mut results = Vec::new();
    let bytes = xml.as_bytes();
    let mut pos = 0usize;

    while pos < bytes.len() {
        let Some(rel_open) = xml[pos..].find('<') else {
            break;
        };
        let open = pos + rel_open;
        let Some(rel_close) = xml[open + 1..].find('>') else {
            break;
        };
        let close = open + 1 + rel_close;
        let inside = xml[open + 1..close].trim();
        pos = close + 1;

        if inside.is_empty()
            || inside.starts_with('/')
            || inside.starts_with('!')
            || inside.starts_with('?')
            || inside.ends_with('/')
        {
            continue;
        }
        let Some(tag_token) = inside.split_whitespace().next() else {
            continue;
        };
        if !xml_local_tag_name(tag_token).eq_ignore_ascii_case(target_tag) {
            continue;
        }

        // Find matching closing tag </...:target_tag> (supporting shallow same-tag nesting).
        let content_start = close + 1;
        let mut search = content_start;
        let mut depth = 1usize;
        while search < bytes.len() {
            let Some(rel_next) = xml[search..].find('<') else {
                break;
            };
            let tag_start = search + rel_next;
            let Some(rel_end) = xml[tag_start + 1..].find('>') else {
                break;
            };
            let tag_end = tag_start + 1 + rel_end;
            let inner = xml[tag_start + 1..tag_end].trim();
            search = tag_end + 1;

            if let Some(closing_raw) = inner.strip_prefix('/') {
                let closing_tok = closing_raw.split_whitespace().next().unwrap_or("");
                if xml_local_tag_name(closing_tok).eq_ignore_ascii_case(target_tag) {
                    depth -= 1;
                    if depth == 0 {
                        results.push(&xml[content_start..tag_start]);
                        pos = tag_end + 1;
                        break;
                    }
                }
            } else if !inner.starts_with('!')
                && !inner.starts_with('?')
                && !inner.ends_with('/')
            {
                let nested_tok = inner.split_whitespace().next().unwrap_or("");
                if xml_local_tag_name(nested_tok).eq_ignore_ascii_case(target_tag) {
                    depth += 1;
                }
            }
        }
    }

    results
}

fn extract_xml_tag_text<'a>(xml: &'a str, target_tag: &str) -> Option<&'a str> {
    find_xml_tag_blocks(xml, target_tag)
        .into_iter()
        .next()
        .map(str::trim)
}

fn parse_upnp_wan_service_from_xml(
    xml: &str,
    location: &ParsedUpnpUrl,
) -> Result<(String, ParsedUpnpUrl), String> {
    let base = extract_xml_tag_text(xml, "URLBase")
        .and_then(|raw| parse_and_validate_upnp_url(raw).ok())
        .filter(|parsed| parsed.ip == location.ip)
        .unwrap_or_else(|| location.clone());

    let mut best: Option<(usize, String, ParsedUpnpUrl)> = None;
    for service_block in find_xml_tag_blocks(xml, "service") {
        let Some(service_type) = extract_xml_tag_text(service_block, "serviceType") else {
            continue;
        };
        let Some(priority) = UPNP_ALLOWED_SERVICE_TYPES
            .iter()
            .position(|&allowed| allowed == service_type)
        else {
            continue;
        };
        let Some(raw_control_url) = extract_xml_tag_text(service_block, "controlURL") else {
            continue;
        };
        let resolved = resolve_upnp_control_url(raw_control_url, &base)?;
        if best
            .as_ref()
            .is_none_or(|(best_prio, _, _)| priority < *best_prio)
        {
            best = Some((priority, service_type.to_owned(), resolved));
        }
    }

    best.map(|(_, st, ctrl)| (st, ctrl))
        .ok_or_else(|| "UPnP XML missing supported WANIPConnection/WANPPPConnection service".to_owned())
}

fn parse_soap_external_ip(xml: &str) -> Option<String> {
    let raw = extract_xml_tag_text(xml, "NewExternalIPAddress")?;
    let ip: IpAddr = raw.parse().ok()?;
    if ip.is_unspecified() || ip.is_loopback() {
        return None;
    }
    Some(ip.to_string())
}

fn parse_ssdp_location(response: &str) -> Option<ParsedUpnpUrl> {
    for line in response.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("LOCATION") {
            return parse_and_validate_upnp_url(value).ok();
        }
    }
    None
}

fn parse_ssdp_location_from(response: &str, src_ip: IpAddr) -> Option<ParsedUpnpUrl> {
    let location = parse_ssdp_location(response)?;
    if src_ip != IpAddr::V4(location.ip) {
        return None;
    }
    Some(location)
}

fn decode_chunked_body(raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < raw.len() {
        let Some(crlf_rel) = raw[pos..].windows(2).position(|w| w == b"\r\n") else {
            return Err("malformed chunked HTTP response".to_owned());
        };
        let size_line = std::str::from_utf8(&raw[pos..pos + crlf_rel])
            .map_err(|_| "invalid chunk size encoding".to_owned())?;
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex_part, 16)
            .map_err(|_| "invalid chunk size hex".to_owned())?;
        pos += crlf_rel + 2;
        if chunk_len == 0 {
            break;
        }
        if out.len().saturating_add(chunk_len) > UPNP_MAX_HTTP_RESPONSE_BYTES {
            return Err("chunked UPnP response exceeds 64 KiB cap".to_owned());
        }
        let end = pos
            .checked_add(chunk_len)
            .ok_or_else(|| "chunk length overflow".to_owned())?;
        if end > raw.len() {
            return Err("truncated chunked HTTP response".to_owned());
        }
        out.extend_from_slice(&raw[pos..end]);
        pos = end;
        if raw.get(pos..pos + 2) == Some(b"\r\n") {
            pos += 2;
        }
    }
    Ok(out)
}

fn upnp_http_request(
    url: &ParsedUpnpUrl,
    method: &str,
    soap_action: Option<&str>,
    body: Option<&str>,
    deadline: Instant,
) -> Result<(u16, String), String> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err("UPnP HTTP request timed out".to_owned());
    }

    let addr = SocketAddr::new(IpAddr::V4(url.ip), url.port);
    let mut stream = TcpStream::connect_timeout(&addr, remaining)
        .map_err(|e| format!("UPnP TCP connect to {addr} failed: {e}"))?;
    let _ = stream.set_read_timeout(Some(remaining));
    let _ = stream.set_write_timeout(Some(remaining));

    let body_bytes = body.unwrap_or("").as_bytes();
    let mut req = format!(
        "{method} {} HTTP/1.1\r\nHost: {}:{}\r\nUser-Agent: Velox/0.5\r\nConnection: close\r\n",
        url.path, url.ip, url.port
    );
    if let Some(action) = soap_action {
        req.push_str("Content-Type: text/xml; charset=\"utf-8\"\r\n");
        let _ = write!(&mut req, "SOAPACTION: \"{action}\"\r\n");
        let _ = write!(&mut req, "Content-Length: {}\r\n", body_bytes.len());
    }
    req.push_str("\r\n");

    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("UPnP HTTP header write failed: {e}"))?;
    if !body_bytes.is_empty() {
        stream
            .write_all(body_bytes)
            .map_err(|e| format!("UPnP HTTP body write failed: {e}"))?;
    }
    let _ = stream.flush();

    let mut raw = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("UPnP HTTP read timed out".to_owned());
        }
        let _ = stream.set_read_timeout(Some(left));
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if raw.len().saturating_add(n) > UPNP_MAX_HTTP_RESPONSE_BYTES {
                    return Err(format!(
                        "UPnP HTTP response exceeded {UPNP_MAX_HTTP_RESPONSE_BYTES}-byte cap"
                    ));
                }
                raw.extend_from_slice(&chunk[..n]);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err)
                if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
                    && !raw.is_empty() =>
            {
                break;
            }
            Err(err) => {
                return Err(format!("UPnP HTTP read failed: {err}"));
            }
        }
    }

    let (header_end, sep_len) = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|p| (p, 4usize))
        .or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|p| (p, 2usize)))
        .ok_or_else(|| "malformed UPnP HTTP response (missing header terminator)".to_owned())?;

    let header_str = std::str::from_utf8(&raw[..header_end])
        .map_err(|_| "invalid UTF-8 in UPnP HTTP headers".to_owned())?;
    let status_line = header_str
        .lines()
        .next()
        .ok_or_else(|| "empty UPnP HTTP status line".to_owned())?;
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("invalid UPnP HTTP status line: {status_line}"))?;

    let is_chunked = header_str.lines().any(|line| {
        line.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
        })
    });

    let body_raw = &raw[header_end + sep_len..];
    let decoded = if is_chunked {
        decode_chunked_body(body_raw)?
    } else {
        body_raw.to_vec()
    };
    let body_text = String::from_utf8_lossy(&decoded).into_owned();
    Ok((status_code, body_text))
}

fn discover_upnp_gateway(
    internal_ip: Ipv4Addr,
    deadline: Instant,
) -> Result<(String, ParsedUpnpUrl), String> {
    let bind_addr = SocketAddr::new(IpAddr::V4(internal_ip), 0);
    let socket = UdpSocket::bind(bind_addr)
        .or_else(|_| UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))))
        .map_err(|e| format!("failed to bind SSDP UDP socket: {e}"))?;

    let ssdp_target = SocketAddr::from((Ipv4Addr::new(239, 255, 255, 250), 1900));

    for st in SSDP_SEARCH_TARGETS {
        let req = format!(
            "M-SEARCH * HTTP/1.1\r\n\
             HOST: {SSDP_MULTICAST_ADDR}\r\n\
             MAN: \"ssdp:discover\"\r\n\
             MX: 2\r\n\
             ST: {st}\r\n\r\n"
        );
        let _ = socket.send_to(req.as_bytes(), ssdp_target);
    }

    let mut seen_urls: HashSet<String> = HashSet::new();
    let mut buf = [0u8; 2048];
    let mut last_err = "no UPnP Internet Gateway Device discovered on LAN".to_owned();

    loop {
        let now = Instant::now();
        if now >= deadline || seen_urls.len() >= UPNP_MAX_DISCOVERED_LOCATIONS {
            return Err(last_err);
        }
        let remaining = deadline.saturating_duration_since(now);
        let _ = socket.set_read_timeout(Some(remaining.min(Duration::from_millis(250))));

        match socket.recv_from(&mut buf) {
            Ok((len, src)) => {
                let text = String::from_utf8_lossy(&buf[..len]);
                let Some(location) = parse_ssdp_location_from(&text, src.ip()) else {
                    continue;
                };
                if !seen_urls.insert(location.to_url_string()) {
                    continue;
                }
                match upnp_http_request(&location, "GET", None, None, deadline) {
                    Ok((status, xml)) if (200..=299).contains(&status) => {
                        match parse_upnp_wan_service_from_xml(&xml, &location) {
                            Ok(found) => return Ok(found),
                            Err(err) => last_err = err,
                        }
                    }
                    Ok((status, _)) => {
                        last_err = format!("UPnP description fetch returned HTTP {status}");
                    }
                    Err(err) => {
                        last_err = err;
                    }
                }
            }
            Err(err) if is_transient_udp_error(&err) => continue,
            Err(err) => return Err(format!("SSDP receive failed: {err}")),
        }
    }
}

fn send_upnp_add_port_mapping(
    control_url: &ParsedUpnpUrl,
    service_type: &str,
    internal_ip: Ipv4Addr,
    internal_port: u16,
    external_port: u16,
    lease_secs: u32,
    deadline: Instant,
) -> Result<(u16, String), String> {
    let body = format!(
        "<?xml version=\"1.0\"?>\
         <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
         <s:Body>\
         <u:AddPortMapping xmlns:u=\"{service_type}\">\
         <NewRemoteHost></NewRemoteHost>\
         <NewExternalPort>{external_port}</NewExternalPort>\
         <NewProtocol>UDP</NewProtocol>\
         <NewInternalPort>{internal_port}</NewInternalPort>\
         <NewInternalClient>{internal_ip}</NewInternalClient>\
         <NewEnabled>1</NewEnabled>\
         <NewPortMappingDescription>Velox Remote Desktop</NewPortMappingDescription>\
         <NewLeaseDuration>{lease_secs}</NewLeaseDuration>\
         </u:AddPortMapping>\
         </s:Body>\
         </s:Envelope>"
    );
    let action = format!("{service_type}#AddPortMapping");
    upnp_http_request(control_url, "POST", Some(&action), Some(&body), deadline)
}

fn query_upnp_external_ip(
    control_url: &ParsedUpnpUrl,
    service_type: &str,
    deadline: Instant,
) -> Option<String> {
    let body = format!(
        "<?xml version=\"1.0\"?>\
         <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
         <s:Body>\
         <u:GetExternalIPAddress xmlns:u=\"{service_type}\">\
         </u:GetExternalIPAddress>\
         </s:Body>\
         </s:Envelope>"
    );
    let action = format!("{service_type}#GetExternalIPAddress");
    let (status, resp) =
        upnp_http_request(control_url, "POST", Some(&action), Some(&body), deadline).ok()?;
    if !(200..=299).contains(&status) {
        return None;
    }
    parse_soap_external_ip(&resp)
}

/// Attempts UPnP IGD UDP port-forwarding on the local LAN router via SSDP + SOAP
/// `AddPortMapping`, enforcing strict RFC1918 anti-SSRF validation and 64 KiB response caps.
pub fn try_upnp_map_udp_port(
    internal_ip: &str,
    internal_port: u16,
    external_port: u16,
    lease_secs: u32,
    timeout: Duration,
) -> Result<UpnpMapping, String> {
    if timeout.is_zero() {
        return Err("UPnP timeout must be greater than zero".to_owned());
    }
    if internal_port == 0 || external_port == 0 {
        return Err("UPnP internal_port and external_port must be non-zero".to_owned());
    }
    let ip: Ipv4Addr = internal_ip
        .trim()
        .parse()
        .map_err(|_| "UPnP internal_ip must be a valid IPv4 address".to_owned())?;
    if !is_rfc1918_ipv4(ip) {
        return Err(format!(
            "UPnP internal_ip {ip} must be an RFC1918 private LAN IPv4 address"
        ));
    }

    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| "UPnP timeout overflow".to_owned())?;

    let (service_type, control_url) = discover_upnp_gateway(ip, deadline)?;
    let (status, resp_body) = send_upnp_add_port_mapping(
        &control_url,
        &service_type,
        ip,
        internal_port,
        external_port,
        lease_secs,
        deadline,
    )?;

    if !(200..=299).contains(&status) {
        // Many consumer routers return SOAP error 725 (OnlyPermanentLeasesSupported) for non-zero lease.
        if lease_secs != 0 && resp_body.contains("725") {
            let (retry_status, _) = send_upnp_add_port_mapping(
                &control_url,
                &service_type,
                ip,
                internal_port,
                external_port,
                0,
                deadline,
            )?;
            if !(200..=299).contains(&retry_status) {
                return Err(format!(
                    "UPnP AddPortMapping failed with HTTP {retry_status} (after permanent-lease fallback)"
                ));
            }
        } else {
            return Err(format!("UPnP AddPortMapping failed with HTTP {status}"));
        }
    }

    let external_ip = query_upnp_external_ip(&control_url, &service_type, deadline);

    Ok(UpnpMapping {
        control_url: control_url.to_url_string(),
        service_type,
        external_port,
        internal_ip: ip.to_string(),
        internal_port,
        external_ip,
    })
}

/// Removes a previously created UPnP UDP port mapping via SOAP `DeletePortMapping`.
pub fn try_upnp_unmap_udp_port(mapping: &UpnpMapping, timeout: Duration) -> Result<(), String> {
    if timeout.is_zero() {
        return Err("UPnP timeout must be greater than zero".to_owned());
    }
    if mapping.external_port == 0 {
        return Err("UPnP mapping external_port must be non-zero".to_owned());
    }
    if !UPNP_ALLOWED_SERVICE_TYPES.contains(&mapping.service_type.as_str()) {
        return Err("UPnP mapping service_type is not an allowed WAN service".to_owned());
    }
    let control_url = parse_and_validate_upnp_url(&mapping.control_url)?;
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| "UPnP timeout overflow".to_owned())?;

    let body = format!(
        "<?xml version=\"1.0\"?>\
         <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
         <s:Body>\
         <u:DeletePortMapping xmlns:u=\"{}\">\
         <NewRemoteHost></NewRemoteHost>\
         <NewExternalPort>{}</NewExternalPort>\
         <NewProtocol>UDP</NewProtocol>\
         </u:DeletePortMapping>\
         </s:Body>\
         </s:Envelope>",
        mapping.service_type, mapping.external_port
    );
    let action = format!("{}#DeletePortMapping", mapping.service_type);
    let (status, _) =
        upnp_http_request(&control_url, "POST", Some(&action), Some(&body), deadline)?;
    if !(200..=299).contains(&status) {
        return Err(format!("UPnP DeletePortMapping failed with HTTP {status}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_stun_response_with_attrs(txid: &[u8; 12], attrs: &[(u16, Vec<u8>)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (attr_type, val) in attrs {
            body.extend_from_slice(&attr_type.to_be_bytes());
            body.extend_from_slice(&(val.len() as u16).to_be_bytes());
            body.extend_from_slice(val);
            let pad = (4 - (val.len() % 4)) % 4;
            body.resize(body.len() + pad, 0);
        }
        let mut pkt = Vec::with_capacity(STUN_HEADER_LEN + body.len());
        pkt.extend_from_slice(&STUN_BINDING_SUCCESS_RESPONSE.to_be_bytes());
        pkt.extend_from_slice(&(body.len() as u16).to_be_bytes());
        pkt.extend_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
        pkt.extend_from_slice(txid);
        pkt.extend_from_slice(&body);
        pkt
    }

    fn encode_xor_mapped_v4(ip: Ipv4Addr, port: u16) -> Vec<u8> {
        let xport = port ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
        let xip = u32::from(ip) ^ STUN_MAGIC_COOKIE;
        let mut out = vec![0x00, STUN_FAMILY_IPV4];
        out.extend_from_slice(&xport.to_be_bytes());
        out.extend_from_slice(&xip.to_be_bytes());
        out
    }

    fn encode_xor_mapped_v6(ip: Ipv6Addr, port: u16, txid: &[u8; 12]) -> Vec<u8> {
        let xport = port ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
        let mut mask = [0u8; 16];
        mask[0..4].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
        mask[4..16].copy_from_slice(txid);
        let mut out = vec![0x00, STUN_FAMILY_IPV6];
        out.extend_from_slice(&xport.to_be_bytes());
        for (b, m) in ip.octets().iter().zip(mask.iter()) {
            out.push(b ^ m);
        }
        out
    }

    fn encode_mapped_v4(ip: Ipv4Addr, port: u16) -> Vec<u8> {
        let mut out = vec![0x00, STUN_FAMILY_IPV4];
        out.extend_from_slice(&port.to_be_bytes());
        out.extend_from_slice(&ip.octets());
        out
    }

    #[test]
    fn stun_parser_decodes_xor_mapped_ipv4_and_ipv6() {
        let txid = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC];
        let v4_ip = Ipv4Addr::new(203, 0, 113, 42);
        let v4_pkt = build_stun_response_with_attrs(
            &txid,
            &[(STUN_ATTR_XOR_MAPPED_ADDRESS, encode_xor_mapped_v4(v4_ip, 51234))],
        );
        let decoded_v4 = parse_stun_binding_response(&v4_pkt, &txid).expect("decode v4");
        assert_eq!(decoded_v4, SocketAddr::new(IpAddr::V4(v4_ip), 51234));

        let v6_ip: Ipv6Addr = "2001:db8:85a3::8a2e:370:7334".parse().expect("v6");
        let v6_pkt = build_stun_response_with_attrs(
            &txid,
            &[(
                STUN_ATTR_XOR_MAPPED_ADDRESS,
                encode_xor_mapped_v6(v6_ip, 47984, &txid),
            )],
        );
        let decoded_v6 = parse_stun_binding_response(&v6_pkt, &txid).expect("decode v6");
        assert_eq!(decoded_v6, SocketAddr::new(IpAddr::V6(v6_ip), 47984));
    }

    #[test]
    fn stun_parser_supports_mapped_address_fallback_and_prefers_xor() {
        let txid = [0x01u8; 12];
        let fallback_ip = Ipv4Addr::new(198, 51, 100, 7);
        let xor_ip = Ipv4Addr::new(203, 0, 113, 99);

        let mapped_only = build_stun_response_with_attrs(
            &txid,
            &[(STUN_ATTR_MAPPED_ADDRESS, encode_mapped_v4(fallback_ip, 40000))],
        );
        assert_eq!(
            parse_stun_binding_response(&mapped_only, &txid).expect("mapped fallback"),
            SocketAddr::new(IpAddr::V4(fallback_ip), 40000)
        );

        let both = build_stun_response_with_attrs(
            &txid,
            &[
                (STUN_ATTR_MAPPED_ADDRESS, encode_mapped_v4(fallback_ip, 40000)),
                (STUN_ATTR_XOR_MAPPED_ADDRESS, encode_xor_mapped_v4(xor_ip, 47984)),
            ],
        );
        assert_eq!(
            parse_stun_binding_response(&both, &txid).expect("xor preferred"),
            SocketAddr::new(IpAddr::V4(xor_ip), 47984)
        );
    }

    #[test]
    fn stun_parser_rejects_txid_mismatch_and_malformed_packets() {
        let txid = [0x42u8; 12];
        let wrong_txid = [0x43u8; 12];
        let v4_ip = Ipv4Addr::new(203, 0, 113, 1);
        let pkt = build_stun_response_with_attrs(
            &txid,
            &[(STUN_ATTR_XOR_MAPPED_ADDRESS, encode_xor_mapped_v4(v4_ip, 47984))],
        );
        assert!(parse_stun_binding_response(&pkt, &wrong_txid).is_err());

        let mut bad_cookie = pkt.clone();
        bad_cookie[4] ^= 0xFF;
        assert!(parse_stun_binding_response(&bad_cookie, &txid).is_err());

        let mut bad_type = pkt.clone();
        bad_type[0..2].copy_from_slice(&STUN_BINDING_REQUEST.to_be_bytes());
        assert!(parse_stun_binding_response(&bad_type, &txid).is_err());

        assert!(parse_stun_binding_response(&pkt[..10], &txid).is_err());

        let zero_port = build_stun_response_with_attrs(
            &txid,
            &[(STUN_ATTR_XOR_MAPPED_ADDRESS, encode_xor_mapped_v4(v4_ip, 0))],
        );
        assert!(parse_stun_binding_response(&zero_port, &txid).is_err());
    }

    #[test]
    fn stun_socket_discovery_ignores_non_stun_and_wrong_txid() {
        let mock_server = UdpSocket::bind("127.0.0.1:0").expect("bind mock stun");
        let server_addr = mock_server.local_addr().expect("mock addr");
        mock_server
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");

        let expected = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 77)), 54321);
        let handle = std::thread::spawn(move || {
            let mut req = [0u8; 128];
            let (len, from) = mock_server.recv_from(&mut req).expect("recv stun req");
            assert_eq!(len, STUN_HEADER_LEN);
            let mut txid = [0u8; 12];
            txid.copy_from_slice(&req[8..20]);

            // 1. Non-STUN packet (ignored)
            let _ = mock_server.send_to(b"NOT_A_STUN_PACKET", from);
            // 2. Wrong transaction ID (ignored)
            let mut wrong_txid = txid;
            wrong_txid[0] ^= 0xAA;
            let wrong_pkt = build_stun_response_with_attrs(
                &wrong_txid,
                &[(
                    STUN_ATTR_XOR_MAPPED_ADDRESS,
                    encode_xor_mapped_v4(Ipv4Addr::new(198, 51, 100, 1), 11111),
                )],
            );
            let _ = mock_server.send_to(&wrong_pkt, from);
            // 3. Valid response
            let ok_pkt = build_stun_response_with_attrs(
                &txid,
                &[(
                    STUN_ATTR_XOR_MAPPED_ADDRESS,
                    encode_xor_mapped_v4(Ipv4Addr::new(203, 0, 113, 77), 54321),
                )],
            );
            let _ = mock_server.send_to(&ok_pkt, from);
        });

        let client = UdpSocket::bind("127.0.0.1:0").expect("bind client");
        let server_str = server_addr.to_string();
        let discovered = discover_public_endpoint_on_socket(
            &client,
            &[server_str.as_str()],
            Duration::from_secs(2),
        )
        .expect("stun discovery succeeds");
        assert_eq!(discovered, expected);
        handle.join().expect("mock server thread joins");
    }

    #[test]
    fn upnp_url_validator_blocks_ssrf_and_accepts_only_rfc1918_http() {
        let ok1 = parse_and_validate_upnp_url("http://192.168.1.1:5000/rootDesc.xml")
            .expect("192.168 valid");
        assert_eq!(ok1.ip, Ipv4Addr::new(192, 168, 1, 1));
        assert_eq!(ok1.port, 5000);
        assert_eq!(ok1.path, "/rootDesc.xml");

        let ok2 = parse_and_validate_upnp_url("http://10.0.0.1/igd.xml").expect("10.x default 80");
        assert_eq!(ok2.port, 80);

        let ok3 =
            parse_and_validate_upnp_url("http://172.16.4.1:49152/desc.xml").expect("172.16 valid");
        assert_eq!(ok3.ip, Ipv4Addr::new(172, 16, 4, 1));

        for rejected in [
            "https://192.168.1.1:443/rootDesc.xml",
            "http://127.0.0.1:5000/rootDesc.xml",
            "http://169.254.169.254:80/latest/meta-data",
            "http://8.8.8.8:80/desc.xml",
            "http://100.64.0.1:5000/desc.xml",
            "http://172.15.0.1:80/desc.xml",
            "http://172.32.0.1:80/desc.xml",
            "http://router.local:5000/desc.xml",
            "http://[::1]:5000/desc.xml",
            "http://user@192.168.1.1:5000/desc.xml",
            "http://192.168.1.1:0/desc.xml",
            "http://192.168.1.1:+80/desc.xml",
            "http://192.168.1.1:80/a\r\nInjected: 1",
            "ééééééé://192.168.1.1:80/desc.xml",
            "http://ééé/desc.xml",
        ] {
            assert!(
                parse_and_validate_upnp_url(rejected).is_err(),
                "expected SSRF rejection for {rejected:?}"
            );
        }
    }

    #[test]
    fn upnp_xml_parser_extracts_wan_control_url_and_blocks_cross_host_ssrf() {
        let loc = parse_and_validate_upnp_url("http://192.168.1.1:49000/igddesc.xml").expect("loc");
        let xml = r#"<?xml version="1.0"?>
        <root xmlns="urn:schemas-upnp-org:device-1-0">
          <device>
            <serviceList>
              <service>
                <serviceType>urn:schemas-upnp-org:service:Layer3Forwarding:1</serviceType>
                <controlURL>/ctl/L3F</controlURL>
              </service>
              <service>
                <serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType>
                <controlURL>/ctl/IPConn</controlURL>
              </service>
            </serviceList>
          </device>
        </root>"#;
        let (st, ctrl) = parse_upnp_wan_service_from_xml(xml, &loc).expect("parse wan");
        assert_eq!(st, "urn:schemas-upnp-org:service:WANIPConnection:1");
        assert_eq!(ctrl.to_url_string(), "http://192.168.1.1:49000/ctl/IPConn");

        // Relative path without leading slash resolves against location directory.
        let xml_rel = r#"<service>
            <serviceType>urn:schemas-upnp-org:service:WANPPPConnection:1</serviceType>
            <controlURL>upnp/control/WANPPPConn1</controlURL>
        </service>"#;
        let (st_ppp, ctrl_ppp) = parse_upnp_wan_service_from_xml(xml_rel, &loc).expect("parse ppp");
        assert_eq!(st_ppp, "urn:schemas-upnp-org:service:WANPPPConnection:1");
        assert_eq!(
            ctrl_ppp.to_url_string(),
            "http://192.168.1.1:49000/upnp/control/WANPPPConn1"
        );

        // SSRF attempt pointing controlURL to AWS metadata or a different LAN host must fail.
        for evil_ctrl in [
            "http://169.254.169.254:80/latest/meta-data",
            "http://192.168.1.50:8080/internal-admin",
        ] {
            let xml_evil = format!(
                "<service>\
                   <serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType>\
                   <controlURL>{evil_ctrl}</controlURL>\
                 </service>"
            );
            assert!(
                parse_upnp_wan_service_from_xml(&xml_evil, &loc).is_err(),
                "expected SSRF rejection for controlURL {evil_ctrl}"
            );
        }
    }

    #[test]
    fn upnp_soap_external_ip_parser_handles_valid_and_invalid_responses() {
        let ok_soap = r#"<?xml version="1.0"?>
        <s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
          <s:Body>
            <u:GetExternalIPAddressResponse xmlns:u="urn:schemas-upnp-org:service:WANIPConnection:1">
              <NewExternalIPAddress>203.0.113.55</NewExternalIPAddress>
            </u:GetExternalIPAddressResponse>
          </s:Body>
        </s:Envelope>"#;
        assert_eq!(
            parse_soap_external_ip(ok_soap).as_deref(),
            Some("203.0.113.55")
        );

        let zero_soap = "<NewExternalIPAddress>0.0.0.0</NewExternalIPAddress>";
        assert_eq!(parse_soap_external_ip(zero_soap), None);

        let missing_soap = "<GetExternalIPAddressResponse></GetExternalIPAddressResponse>";
        assert_eq!(parse_soap_external_ip(missing_soap), None);
    }

    #[test]
    fn ssdp_location_rejects_spoofed_source_ip() {
        let resp = "HTTP/1.1 200 OK\r\nLOCATION: http://192.168.1.1:5000/rootDesc.xml\r\n\r\n";
        let real_router = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1));
        let spoofed_host = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 99));

        assert!(parse_ssdp_location_from(resp, real_router).is_some());
        assert!(parse_ssdp_location_from(resp, spoofed_host).is_none());
    }

    #[test]
    fn public_stun_helpers_classify_and_roundtrip_packets() {
        let (txid, req) = build_stun_binding_request_packet().expect("build stun req");
        assert!(is_stun_binding_request(&req));
        assert!(!is_stun_binding_success(&req));
        assert_eq!(&req[8..20], &txid);

        let ip = Ipv4Addr::new(203, 0, 113, 88);
        let resp = build_stun_response_with_attrs(
            &txid,
            &[(STUN_ATTR_XOR_MAPPED_ADDRESS, encode_xor_mapped_v4(ip, 47984))],
        );
        assert!(is_stun_binding_success(&resp));
        assert!(!is_stun_binding_request(&resp));
        assert_eq!(
            parse_stun_binding_response_packet(&resp, &txid).expect("parse resp"),
            SocketAddr::new(IpAddr::V4(ip), 47984)
        );

        // Short / malformed cookie packets must never match.
        assert!(!is_stun_binding_request(&req[..19]));
        assert!(!is_stun_binding_success(&resp[..19]));
        let mut bad_cookie = resp;
        bad_cookie[4] ^= 0x01;
        assert!(!is_stun_binding_success(&bad_cookie));
    }

    #[test]
    fn punch_neighbor_targets_clamps_ports_and_dedups() {
        let base = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 10)), 47984);
        let list = punch_neighbor_targets(base);
        let ports: Vec<u16> = list.iter().map(SocketAddr::port).collect();
        assert_eq!(ports, vec![47984, 47985, 47986, 47987, 47988, 47983, 47982]);

        let edge_low = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 10)), 1);
        let low_ports: Vec<u16> = punch_neighbor_targets(edge_low)
            .iter()
            .map(SocketAddr::port)
            .collect();
        assert_eq!(low_ports, vec![1, 2, 3, 4, 5]);

        let edge_high = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 10)), 65534);
        let high_ports: Vec<u16> = punch_neighbor_targets(edge_high)
            .iter()
            .map(SocketAddr::port)
            .collect();
        assert_eq!(high_ports, vec![65534, 65535, 65533, 65532]);

        let zero = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 10)), 0);
        assert!(punch_neighbor_targets(zero).is_empty());
    }

    #[test]
    fn probe_nat_behavior_distinguishes_cone_and_symmetric_on_loopback() {
        let spawn_mock_stun = |reported_port: u16| -> (String, std::thread::JoinHandle<()>) {
            let srv = UdpSocket::bind("127.0.0.1:0").expect("bind mock stun");
            srv.set_read_timeout(Some(Duration::from_secs(2)))
                .expect("timeout");
            let addr = srv.local_addr().expect("addr").to_string();
            let handle = std::thread::spawn(move || {
                let mut buf = [0u8; 128];
                if let Ok((n, src)) = srv.recv_from(&mut buf) {
                    if n >= STUN_HEADER_LEN && is_stun_binding_request(&buf[..n]) {
                        let mut txid = [0u8; 12];
                        txid.copy_from_slice(&buf[8..20]);
                        let resp = build_stun_response_with_attrs(
                            &txid,
                            &[(
                                STUN_ATTR_XOR_MAPPED_ADDRESS,
                                encode_xor_mapped_v4(Ipv4Addr::new(198, 51, 100, 7), reported_port),
                            )],
                        );
                        let _ = srv.send_to(&resp, src);
                    }
                }
            });
            (addr, handle)
        };

        // 1. Cone (same external port from both STUN servers)
        let (s1, h1) = spawn_mock_stun(41000);
        let (s2, h2) = spawn_mock_stun(41000);
        let sock = UdpSocket::bind("127.0.0.1:0").expect("client sock");
        let (mapped, behavior) = probe_nat_behavior_on_socket(
            &sock,
            &[s1.as_str(), s2.as_str()],
            Duration::from_secs(2),
        )
        .expect("cone probe");
        assert_eq!(mapped.port(), 41000);
        assert_eq!(behavior, NatBehavior::EndpointIndependent);
        let _ = h1.join();
        let _ = h2.join();

        // 2. Symmetric (different external ports from the two STUN servers)
        let (s3, h3) = spawn_mock_stun(42000);
        let (s4, h4) = spawn_mock_stun(42005);
        let sock2 = UdpSocket::bind("127.0.0.1:0").expect("client sock2");
        let (_, behavior2) = probe_nat_behavior_on_socket(
            &sock2,
            &[s3.as_str(), s4.as_str()],
            Duration::from_secs(2),
        )
        .expect("symmetric probe");
        assert_eq!(behavior2, NatBehavior::Symmetric);
        let _ = h3.join();
        let _ = h4.join();
    }

    #[test]
    fn discover_public_ipv6_endpoint_stun_accepts_global_and_rejects_local_ula() {
        let encode_xor_mapped_v6 = |ip: Ipv6Addr, port: u16, txid: &[u8; 12]| -> Vec<u8> {
            let mut out = Vec::with_capacity(20);
            out.push(0x00);
            out.push(STUN_FAMILY_IPV6);
            let xport = port ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
            out.extend_from_slice(&xport.to_be_bytes());
            let mut mask = [0u8; 16];
            mask[0..4].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
            mask[4..16].copy_from_slice(txid);
            for (&b, &m) in ip.octets().iter().zip(mask.iter()) {
                out.push(b ^ m);
            }
            out
        };

        let spawn_mock_v6_stun = |reported_ip: Ipv6Addr, reported_port: u16| -> Option<(String, std::thread::JoinHandle<()>)> {
            let srv = UdpSocket::bind("[::1]:0").ok()?;
            srv.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
            let addr = srv.local_addr().ok()?.to_string();
            let handle = std::thread::spawn(move || {
                let mut buf = [0u8; 128];
                if let Ok((n, src)) = srv.recv_from(&mut buf) {
                    if n >= STUN_HEADER_LEN && is_stun_binding_request(&buf[..n]) {
                        let mut txid = [0u8; 12];
                        txid.copy_from_slice(&buf[8..20]);
                        let resp = build_stun_response_with_attrs(
                            &txid,
                            &[(
                                STUN_ATTR_XOR_MAPPED_ADDRESS,
                                encode_xor_mapped_v6(reported_ip, reported_port, &txid),
                            )],
                        );
                        let _ = srv.send_to(&resp, src);
                    }
                }
            });
            Some((addr, handle))
        };

        // Pure unit verification of global unicast classification.
        assert!(is_global_unicast_ipv6("2001:db8:cafe::42".parse().expect("v6")));
        assert!(is_global_unicast_ipv6("2a01:4f8:c012::1".parse().expect("v6")));
        assert!(!is_global_unicast_ipv6(Ipv6Addr::UNSPECIFIED));
        assert!(!is_global_unicast_ipv6(Ipv6Addr::LOCALHOST));
        assert!(!is_global_unicast_ipv6("fe80::1".parse().expect("ll")));
        assert!(!is_global_unicast_ipv6("fd7a:115c:a1e0::1".parse().expect("ula")));
        assert!(!is_global_unicast_ipv6("fc00::1".parse().expect("ula fc")));
        assert!(!is_global_unicast_ipv6("ff02::1".parse().expect("mcast")));
        assert!(!is_global_unicast_ipv6("::ffff:203.0.113.10".parse().expect("v4map")));

        // Live loopback IPv6 STUN check if OS has IPv6 loopback enabled.
        let global_ip: Ipv6Addr = "2001:db8:cafe::42".parse().expect("global v6");
        if let Some((srv_addr, h)) = spawn_mock_v6_stun(global_ip, 51234) {
            let discovered =
                discover_public_ipv6_endpoint_stun(&[srv_addr.as_str()], Duration::from_secs(2))
                    .expect("global IPv6 STUN succeeds");
            assert_eq!(discovered, SocketAddr::new(IpAddr::V6(global_ip), 51234));
            let _ = h.join();

            for rejected_ip in [
                "fe80::1234".parse::<Ipv6Addr>().expect("ll"),
                "fd7a:115c:a1e0::77".parse::<Ipv6Addr>().expect("ula"),
                "::1".parse::<Ipv6Addr>().expect("lo"),
                "::ffff:203.0.113.10".parse::<Ipv6Addr>().expect("v4map"),
            ] {
                let (bad_srv, bh) =
                    spawn_mock_v6_stun(rejected_ip, 51234).expect("bind mock bad v6 stun");
                assert!(
                    discover_public_ipv6_endpoint_stun(&[bad_srv.as_str()], Duration::from_secs(2))
                        .is_err(),
                    "non-global IPv6 {rejected_ip} must be rejected"
                );
                let _ = bh.join();
            }
        }
    }
}
