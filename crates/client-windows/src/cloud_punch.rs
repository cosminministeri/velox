//! Native WinHTTP TLS 1.3 + STUN UDP Hole-Punching client for Velox v0.19.0
//! Global Cloud Signaling.
//!
//! Security properties:
//! - Strict `https://` enforcement with standard Windows TLS certificate validation
//!   (`WINHTTP_FLAG_SECURE`, TLS 1.2/1.3, redirects disabled so `X-Velox-Token` / `owner_token`
//!   can never leak across hosts or downgrade to HTTP). Plain `http://127.0.0.1` is accepted
//!   exclusively in unit tests.
//! - Hard `64 KiB` response cap and `5s` per-phase WinHTTP timeouts.
//! - End-to-End AES-256-GCM encryption (`velox-punch-v1` / `velox-punch-ack-v1`) bound to
//!   `from:target:punch_id` AAD via `velox_core::cloud_signaling`.

use std::fmt;
use std::fmt::Write as _;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use velox_core::cloud_signaling::{
    decrypt_with_shared_secret, encrypt_with_shared_secret, validate_punch_target_addr,
    CloudPunchPayload,
};
use velox_core::nat::{
    discover_public_ipv6_endpoint_stun_with_socket, probe_nat_behavior_on_socket,
    punch_neighbor_targets, NatBehavior, DEFAULT_STUN_SERVERS,
};
use velox_signaling::protocol::generate_auth_token;

/// Magic datagram payload matching `crates/core/src/transport.rs::MUX_PUNCH_MAGIC`.
pub const VELOX_PUNCH_MAGIC: &[u8] = b"VELOX_PUNCH_V1";

const MAX_HTTP_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_HTTP_REQUEST_BODY_BYTES: usize = 32 * 1024;
const MAX_URL_BYTES: usize = 512;
const MAX_JSON_DEPTH: usize = 16;
const PUNCH_ACK_MAX_SKEW_SECS: u64 = 60;
#[cfg(windows)]
const HTTP_TIMEOUT_MS: i32 = 5_000;
const STUN_TIMEOUT: Duration = Duration::from_secs(2);
const STUN_IPV6_TIMEOUT: Duration = Duration::from_millis(900);
const POLL_INTERVAL: Duration = Duration::from_millis(350);
const POLL_DEADLINE: Duration = Duration::from_millis(9_000);
const PUNCH_BURST_COUNT: usize = 8;
const PUNCH_BURST_INTERVAL: Duration = Duration::from_millis(30);
#[cfg(windows)]
const USER_AGENT: &str = "Velox-Client/0.22.0";

const PUNCH_ENC_CONTEXT: &str = "velox-punch-v1";
const PUNCH_ACK_ENC_CONTEXT: &str = "velox-punch-ack-v1";

/// Parameters required to coordinate a zero-knowledge STUN UDP hole-punch via Cloud Signaling.
#[derive(Clone, PartialEq, Eq)]
pub struct CloudPunchConfig {
    pub cloud_url: String,
    pub from_velox_id: String,
    pub owner_token: String,
    pub target_velox_id: String,
    pub shared_secret: String,
    pub local_lan_ip: Option<String>,
    pub local_tailscale_ip: Option<String>,
    pub pin_opt: Option<String>,
}

impl fmt::Debug for CloudPunchConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloudPunchConfig")
            .field("cloud_url", &self.cloud_url)
            .field("from_velox_id", &self.from_velox_id)
            .field("owner_token", &"[REDACTED]")
            .field("target_velox_id", &self.target_velox_id)
            .field("shared_secret", &"[REDACTED]")
            .field("local_lan_ip", &self.local_lan_ip)
            .field("local_tailscale_ip", &self.local_tailscale_ip)
            .field("pin_opt", &self.pin_opt.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedCloudUrl {
    pub is_https: bool,
    pub host: String,
    pub port: u16,
    /// Normalized path prefix without trailing slash (empty or starts with `/`).
    pub base_path: String,
}

impl ParsedCloudUrl {
    fn endpoint_path(&self, suffix: &str) -> String {
        format!("{}{suffix}", self.base_path)
    }

    fn canonical_base(&self) -> String {
        let scheme = if self.is_https { "https" } else { "http" };
        let default_port = if self.is_https { 443 } else { 80 };
        let host_fmt = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == default_port {
            format!("{scheme}://{host_fmt}{}", self.base_path)
        } else {
            format!("{scheme}://{host_fmt}:{}{}", self.port, self.base_path)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PunchAckEntry {
    pub punch_id: String,
    pub from_velox_id: String,
    pub encrypted_payload: String,
    pub created_at: u64,
}

/// Validates and normalizes a Velox ID (`VLX-XXXX-XXXX`, uppercase hex).
pub(crate) fn normalize_velox_id(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.len() != 13 {
        return Err(format!(
            "invalid Velox ID '{trimmed}' (expected VLX-XXXX-XXXX)"
        ));
    }
    let upper = trimmed.to_ascii_uppercase();
    let bytes = upper.as_bytes();
    let valid = &bytes[0..4] == b"VLX-"
        && bytes[4..8].iter().all(|b| b.is_ascii_hexdigit())
        && bytes[8] == b'-'
        && bytes[9..13].iter().all(|b| b.is_ascii_hexdigit());
    if !valid {
        return Err(format!(
            "invalid Velox ID '{trimmed}' (expected VLX-XXXX-XXXX)"
        ));
    }
    Ok(upper)
}

pub(crate) fn is_valid_velox_id(raw: &str) -> bool {
    normalize_velox_id(raw).is_ok()
}

/// Validates a Cloud Signaling base URL (`https://...`, plus `http://127.0.0.1[:port]` in tests).
pub(crate) fn validate_cloud_base_url(raw: &str) -> Result<String, String> {
    let parsed = parse_cloud_url(raw, cfg!(test))?;
    Ok(parsed.canonical_base())
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        s.get(prefix.len()..)
    } else {
        None
    }
}

fn parse_cloud_url(raw: &str, allow_test_loopback_http: bool) -> Result<ParsedCloudUrl, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_URL_BYTES {
        return Err("cloud URL is empty or exceeds maximum length".to_owned());
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '@' | '#' | '?' | '\\'))
    {
        return Err("cloud URL contains disallowed characters".to_owned());
    }

    let (is_https, rest) = if let Some(r) = strip_prefix_ci(trimmed, "https://") {
        (true, r)
    } else if let Some(r) = strip_prefix_ci(trimmed, "http://") {
        if !allow_test_loopback_http {
            return Err("cloud URL must use https:// (plain http:// is rejected)".to_owned());
        }
        (false, r)
    } else {
        return Err("cloud URL must start with https://".to_owned());
    };

    let (authority, raw_path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err("cloud URL is missing host".to_owned());
    }

    let (host, port) = parse_authority(authority, if is_https { 443 } else { 80 })?;

    if !is_https && host != "127.0.0.1" {
        return Err(
            "plain http:// cloud URL is only permitted for 127.0.0.1 in tests".to_owned(),
        );
    }

    let base_path = raw_path.trim_end_matches('/').to_owned();
    if base_path.contains("..") {
        return Err("cloud URL path must not contain '..'".to_owned());
    }

    Ok(ParsedCloudUrl {
        is_https,
        host,
        port,
        base_path,
    })
}

fn parse_authority(authority: &str, default_port: u16) -> Result<(String, u16), String> {
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ipv6_part, rest)) = after_open.split_once(']') else {
            return Err("cloud URL has unclosed IPv6 bracket".to_owned());
        };
        if ipv6_part.parse::<Ipv6Addr>().is_err() {
            return Err(format!("cloud URL has invalid IPv6 host '{ipv6_part}'"));
        }
        let port = if rest.is_empty() {
            default_port
        } else if let Some(port_str) = rest.strip_prefix(':') {
            parse_nonzero_port(port_str)?
        } else {
            return Err("cloud URL has invalid characters after IPv6 host".to_owned());
        };
        return Ok((ipv6_part.to_owned(), port));
    }

    if authority.contains(['[', ']']) {
        return Err("cloud URL has malformed brackets".to_owned());
    }

    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => {
            if p.contains(':') {
                return Err("cloud URL IPv6 literal must be bracketed".to_owned());
            }
            (h, parse_nonzero_port(p)?)
        }
        None => (authority, default_port),
    };

    if host.is_empty() || host.len() > 253 {
        return Err("cloud URL host is empty or too long".to_owned());
    }
    if host.parse::<Ipv4Addr>().is_err() && !is_valid_dns_hostname(host) {
        return Err(format!("cloud URL host '{host}' is invalid"));
    }

    Ok((host.to_owned(), port))
}

fn parse_nonzero_port(raw: &str) -> Result<u16, String> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("invalid cloud URL port '{raw}'"));
    }
    let port = raw
        .parse::<u16>()
        .map_err(|_| format!("cloud URL port '{raw}' out of range"))?;
    if port == 0 {
        return Err("cloud URL port must be non-zero".to_owned());
    }
    Ok(port)
}

fn is_valid_dns_hostname(host: &str) -> bool {
    let trimmed = host.strip_suffix('.').unwrap_or(host);
    if trimmed.is_empty() {
        return false;
    }
    trimmed.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

fn validate_owner_token(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err("cloud owner_token is empty or exceeds 128 bytes".to_owned());
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err("cloud owner_token contains disallowed characters".to_owned());
    }
    Ok(trimmed.to_owned())
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn generate_punch_id() -> Result<String, String> {
    let raw = generate_auth_token()
        .map_err(|e| format!("CSPRNG failure generating cloud punch_id: {e}"))?;
    let mut out = String::with_capacity(16);
    for byte in &raw[..8] {
        let _ = write!(&mut out, "{byte:02x}");
    }
    Ok(out)
}

fn build_punch_request_json(
    punch_id: &str,
    from_velox_id: &str,
    owner_token: &str,
    target_velox_id: &str,
    encrypted_payload: &str,
) -> String {
    let mut out = String::with_capacity(256 + encrypted_payload.len());
    out.push('{');
    push_kv_str(&mut out, "punch_id", punch_id, true);
    push_kv_str(&mut out, "from_velox_id", from_velox_id, true);
    push_kv_str(&mut out, "owner_token", owner_token, true);
    push_kv_str(&mut out, "target_velox_id", target_velox_id, true);
    push_kv_str(&mut out, "encrypted_payload", encrypted_payload, false);
    out.push('}');
    out
}

/// Parses a single `punch_ack` entry (or `null`) from a
/// `GET /api/v1/punch-ack?punch_id=<hex>` JSON response.
pub(crate) fn parse_punch_ack_response(body: &str) -> Result<Option<PunchAckEntry>, String> {
    if body.len() > MAX_HTTP_RESPONSE_BYTES {
        return Err(format!(
            "punch-ack JSON exceeds {MAX_HTTP_RESPONSE_BYTES}-byte cap"
        ));
    }
    let root = parse_json_root(body)?;
    let JsonValue::Object(fields) = root else {
        return Err("punch-ack JSON root must be an object".to_owned());
    };

    let mut api_ok = true;
    let mut api_error: Option<String> = None;
    let mut raw_ack: Option<Vec<(String, JsonValue)>> = None;

    for (k, v) in fields {
        match (k.as_str(), v) {
            ("ok", JsonValue::Bool(b)) => api_ok = b,
            ("ok", _) => return Err("'ok' field must be a JSON boolean".to_owned()),
            ("error", JsonValue::Str(s)) => api_error = Some(s),
            ("punch_ack", JsonValue::Object(entry_fields)) => raw_ack = Some(entry_fields),
            ("punch_ack", JsonValue::Null) => raw_ack = None,
            ("punch_ack", _) => {
                return Err("'punch_ack' field must be a JSON object or null".to_owned());
            }
            _ => {}
        }
    }

    if !api_ok {
        return Err(format!(
            "cloud signaling punch-ack returned error: {}",
            api_error.unwrap_or_else(|| "unknown".to_owned())
        ));
    }

    let Some(entry_fields) = raw_ack else {
        return Ok(None);
    };

    let mut punch_id: Option<String> = None;
    let mut from_velox_id: Option<String> = None;
    let mut encrypted_payload: Option<String> = None;
    let mut created_at: u64 = 0;

    for (k, v) in entry_fields {
        match (k.as_str(), v) {
            ("punch_id", JsonValue::Str(s)) if !s.trim().is_empty() => {
                punch_id = Some(s.trim().to_owned());
            }
            ("from_velox_id", JsonValue::Str(s)) if !s.trim().is_empty() => {
                from_velox_id = Some(s.trim().to_ascii_uppercase());
            }
            ("encrypted_payload", JsonValue::Str(s)) if !s.trim().is_empty() => {
                encrypted_payload = Some(s.trim().to_owned());
            }
            ("created_at", JsonValue::Int(n)) if n >= 0 => {
                created_at = n as u64;
            }
            _ => {}
        }
    }

    match (punch_id, from_velox_id, encrypted_payload) {
        (Some(pid), Some(from_id), Some(enc)) => Ok(Some(PunchAckEntry {
            punch_id: pid,
            from_velox_id: from_id,
            encrypted_payload: enc,
            created_at,
        })),
        _ => Err("punch_ack object missing required fields".to_owned()),
    }
}

#[cfg(test)]
fn validate_punch_ack_payload_with_policy(
    decoded: &CloudPunchPayload,
    socket_is_v6: bool,
    now_unix: u64,
    allow_loopback: bool,
) -> Result<SocketAddr, String> {
    if now_unix == 0 {
        return Err("local system clock is unavailable for punch ack freshness check".to_owned());
    }
    if decoded.ts_unix == 0 || now_unix.abs_diff(decoded.ts_unix) > PUNCH_ACK_MAX_SKEW_SECS {
        return Err(format!(
            "cloud punch ack timestamp ts_unix={} is zero or stale (now={}, max_skew={}s)",
            decoded.ts_unix, now_unix, PUNCH_ACK_MAX_SKEW_SECS
        ));
    }
    let pub_str = decoded
        .pub_addr
        .as_deref()
        .ok_or_else(|| "cloud punch ack missing host pub_addr".to_owned())?;
    let addr = validate_punch_target_addr(pub_str, allow_loopback)?;
    if addr.is_ipv6() != socket_is_v6 {
        return Err(format!(
            "cloud punch ack host pub_addr '{addr}' IP family does not match bound UDP socket"
        ));
    }
    Ok(addr)
}

fn validate_punch_ack_v6_with_policy(
    decoded: &CloudPunchPayload,
    allow_loopback: bool,
) -> Option<SocketAddr> {
    let raw = decoded.pub_v6.as_deref()?;
    match validate_punch_target_addr(raw, allow_loopback) {
        Ok(addr) if addr.is_ipv6() => Some(addr),
        Ok(other) => {
            tracing::debug!(
                pub_v6 = %other,
                "ignoring non-IPv6 socket address inside cloud punch ack pub_v6"
            );
            None
        }
        Err(err) => {
            tracing::debug!(
                error = %err,
                "ignoring invalid cloud punch ack pub_v6 target"
            );
            None
        }
    }
}

fn validate_punch_ack_targets_with_policy(
    decoded: &CloudPunchPayload,
    socket_is_v6: bool,
    now_unix: u64,
    allow_loopback: bool,
) -> Result<(Option<SocketAddr>, Option<SocketAddr>), String> {
    if now_unix == 0 {
        return Err("local system clock is unavailable for punch ack freshness check".to_owned());
    }
    if decoded.ts_unix == 0 || now_unix.abs_diff(decoded.ts_unix) > PUNCH_ACK_MAX_SKEW_SECS {
        return Err(format!(
            "cloud punch ack timestamp ts_unix={} is zero or stale (now={}, max_skew={}s)",
            decoded.ts_unix, now_unix, PUNCH_ACK_MAX_SKEW_SECS
        ));
    }
    let host_v6 = validate_punch_ack_v6_with_policy(decoded, allow_loopback);
    let primary = match decoded.pub_addr.as_deref() {
        Some(pub_str) => {
            let addr = validate_punch_target_addr(pub_str, allow_loopback)?;
            if addr.is_ipv6() != socket_is_v6 {
                return Err(format!(
                    "cloud punch ack host pub_addr '{addr}' IP family does not match bound UDP socket"
                ));
            }
            Some(addr)
        }
        None => None,
    };
    if primary.is_none() && host_v6.is_none() {
        return Err("cloud punch ack missing both host pub_addr and valid pub_v6".to_owned());
    }
    Ok((primary, host_v6))
}

/// Output of a completed Cloud STUN hole-punch handshake including dual-stack IPv6 target and
/// NAT behavior diagnostics.
pub struct CloudPunchPrepared {
    pub socket: UdpSocket,
    pub v6_socket: Option<UdpSocket>,
    pub host_pub_addr: SocketAddr,
    pub host_pub_v6: Option<SocketAddr>,
    pub nat_behavior: NatBehavior,
    pub nat_symmetric: bool,
}

fn send_multi_port_punch_burst(
    sock: &UdpSocket,
    target_pub_addr: SocketAddr,
    burst_count: usize,
    burst_interval: Duration,
) -> Result<usize, String> {
    let mut burst_targets = punch_neighbor_targets(target_pub_addr);
    if burst_targets.is_empty() {
        burst_targets.push(target_pub_addr);
    }

    let mut sent_primary = false;
    let mut last_primary_err: Option<std::io::Error> = None;
    for i in 0..burst_count {
        for &addr in &burst_targets {
            match sock.send_to(VELOX_PUNCH_MAGIC, addr) {
                Ok(_) => {
                    if addr == target_pub_addr {
                        sent_primary = true;
                    }
                }
                Err(err) => {
                    tracing::debug!(
                        target = %addr,
                        primary = (addr == target_pub_addr),
                        attempt = i + 1,
                        error = %err,
                        "cloud UDP punch burst packet failed"
                    );
                    if addr == target_pub_addr {
                        last_primary_err = Some(err);
                    }
                }
            }
        }
        if i + 1 < burst_count {
            std::thread::sleep(burst_interval);
        }
    }

    if !sent_primary {
        return Err(format!(
            "failed to send UDP punch burst to {target_pub_addr}: {}",
            last_primary_err
                .map(|e| e.to_string())
                .unwrap_or_else(|| "unknown socket error".to_owned())
        ));
    }

    Ok(burst_targets.len())
}

/// Discovers our real external NAT mapping and NAT behavior (`EndpointIndependent` vs `Symmetric`)
/// via STUN on a fresh UDP socket, coordinates an E2E AES-256-GCM punch handshake through Velox
/// Cloud Signaling, sends an 8-wave multi-port `VELOX_PUNCH_V1` pinhole burst across
/// `punch_neighbor_targets(host_pub_addr)` from the same UDP socket, and returns the pre-bound
/// socket with NAT diagnostics ready for
/// [`velox_core::transport::QuicClientSession::connect_on_socket`].
pub fn prepare_cloud_punched_socket_with_diagnostics(
    cfg: &CloudPunchConfig,
) -> Result<CloudPunchPrepared, String> {
    // Validate config eagerly before binding a socket or querying STUN.
    let parsed_url = parse_cloud_url(&cfg.cloud_url, cfg!(test))?;
    let from_id = normalize_velox_id(&cfg.from_velox_id)?;
    let target_id = normalize_velox_id(&cfg.target_velox_id)?;
    let owner_token = validate_owner_token(&cfg.owner_token)?;
    if cfg.shared_secret.trim().is_empty() {
        return Err("cloud punch shared_secret must not be empty".to_owned());
    }

    let sock = UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)))
        .map_err(|e| format!("failed to bind UDP socket for cloud STUN punch: {e}"))?;
    let (v4_probe_res, v6_stun_pair) = std::thread::scope(|s| {
        let v6_handle = s.spawn(|| {
            discover_public_ipv6_endpoint_stun_with_socket(DEFAULT_STUN_SERVERS, STUN_IPV6_TIMEOUT)
                .ok()
        });
        let v4_res = probe_nat_behavior_on_socket(&sock, DEFAULT_STUN_SERVERS, STUN_TIMEOUT);
        let v6_opt = v6_handle.join().ok().flatten();
        (v4_res, v6_opt)
    });
    let (client_pub_v6, mut v6_socket) = match v6_stun_pair {
        Some((addr, s6)) => (Some(addr), Some(s6)),
        None => (None, None),
    };
    let (client_pub_addr, nat_behavior) =
        v4_probe_res.map_err(|e| format!("cloud STUN discovery failed: {e}"))?;
    let nat_symmetric = nat_behavior == NatBehavior::Symmetric;
    if let Some(v6) = client_pub_v6 {
        tracing::info!(
            client_pub_v6 = %v6,
            "discovered global IPv6 endpoint via STUN for dual-stack cloud punch"
        );
    }
    if nat_symmetric {
        tracing::warn!(
            client_pub_addr = %client_pub_addr,
            nat_behavior = ?nat_behavior,
            "symmetric NAT detected during STUN probe; attempting multi-port neighbor punch burst"
        );
    }

    let (socket, host_pub_addr, host_pub_v6) = prepare_cloud_punched_socket_with_endpoint(
        &parsed_url,
        &from_id,
        &owner_token,
        &target_id,
        cfg,
        sock,
        &mut v6_socket,
        client_pub_addr,
        client_pub_v6,
        nat_behavior,
        POLL_INTERVAL,
        POLL_DEADLINE,
    )?;

    Ok(CloudPunchPrepared {
        socket,
        v6_socket,
        host_pub_addr,
        host_pub_v6,
        nat_behavior,
        nat_symmetric,
    })
}

/// Backwards-compatible wrapper around [`prepare_cloud_punched_socket_with_diagnostics`] returning
/// `(prebound_socket, host_pub_addr)`.
pub fn prepare_cloud_punched_socket(
    cfg: &CloudPunchConfig,
) -> Result<(UdpSocket, SocketAddr), String> {
    let prepared = prepare_cloud_punched_socket_with_diagnostics(cfg)?;
    Ok((prepared.socket, prepared.host_pub_addr))
}

#[allow(clippy::too_many_arguments)]
fn prepare_cloud_punched_socket_with_endpoint(
    parsed_url: &ParsedCloudUrl,
    from_id: &str,
    owner_token: &str,
    target_id: &str,
    cfg: &CloudPunchConfig,
    sock: UdpSocket,
    v6_socket: &mut Option<UdpSocket>,
    client_pub_addr: SocketAddr,
    client_pub_v6: Option<SocketAddr>,
    nat_behavior: NatBehavior,
    poll_interval: Duration,
    poll_deadline: Duration,
) -> Result<(UdpSocket, SocketAddr, Option<SocketAddr>), String> {
    let local_addr = sock
        .local_addr()
        .map_err(|e| format!("failed to inspect local UDP socket address: {e}"))?;
    let local_port = local_addr.port();
    let socket_is_v6 = local_addr.is_ipv6();

    let punch_id = generate_punch_id()?;
    let payload = CloudPunchPayload {
        pub_addr: Some(client_pub_addr.to_string()),
        pub_v6: client_pub_v6.map(|a| a.to_string()),
        lan_ip: cfg.local_lan_ip.clone(),
        tailscale_ip: cfg.local_tailscale_ip.clone(),
        port: local_port,
        ts_unix: now_unix_secs(),
        pin: cfg.pin_opt.clone(),
    };

    let punch_aad = format!("{from_id}:{target_id}:{punch_id}");
    let encrypted_payload = encrypt_with_shared_secret(
        &cfg.shared_secret,
        PUNCH_ENC_CONTEXT,
        &punch_aad,
        payload.to_json_string().as_bytes(),
    )?;

    let post_body = build_punch_request_json(
        &punch_id,
        from_id,
        owner_token,
        target_id,
        &encrypted_payload,
    );
    let post_path = parsed_url.endpoint_path("/api/v1/punch");
    let post_headers = [
        "Content-Type: application/json; charset=utf-8\r\n",
        "Accept: application/json\r\n",
    ];
    let (status, resp_bytes) = winhttp_request(
        parsed_url,
        "POST",
        &post_path,
        &post_headers,
        Some(post_body.as_bytes()),
        MAX_HTTP_RESPONSE_BYTES,
    )?;
    if status != 200 {
        return Err(format!(
            "cloud signaling POST /api/v1/punch failed with HTTP {status}"
        ));
    }
    if let Ok(resp_str) = std::str::from_utf8(&resp_bytes) {
        if let Ok(JsonValue::Object(fields)) = parse_json_root(resp_str) {
            if fields
                .iter()
                .any(|(k, v)| k == "ok" && matches!(v, JsonValue::Bool(false)))
            {
                return Err("cloud signaling POST /api/v1/punch returned ok=false".to_owned());
            }
        }
    }

    tracing::info!(
        from_velox_id = %from_id,
        target_velox_id = %target_id,
        punch_id = %punch_id,
        client_pub_addr = %client_pub_addr,
        nat_behavior = ?nat_behavior,
        local_port,
        "sent E2E cloud STUN punch request; polling dedicated /api/v1/punch-ack for host ack"
    );

    let punch_ack_path = parsed_url.endpoint_path(&format!("/api/v1/punch-ack?punch_id={punch_id}"));
    let id_header = format!("X-Velox-Id: {from_id}\r\n");
    let token_header = format!("X-Velox-Token: {owner_token}\r\n");
    let ack_headers = [
        "Accept: application/json\r\n",
        id_header.as_str(),
        token_header.as_str(),
    ];
    let ack_aad = format!("{target_id}:{from_id}:{punch_id}");

    let deadline = Instant::now() + poll_deadline;
    let mut host_targets: Option<(Option<SocketAddr>, Option<SocketAddr>)> = None;

    loop {
        match winhttp_request(
            parsed_url,
            "GET",
            &punch_ack_path,
            &ack_headers,
            None,
            MAX_HTTP_RESPONSE_BYTES,
        ) {
            Ok((200, body_bytes)) => {
                if let Ok(body_str) = std::str::from_utf8(&body_bytes) {
                    match parse_punch_ack_response(body_str) {
                        Ok(Some(ack)) => {
                            if ack.punch_id != punch_id
                                || !ack.from_velox_id.eq_ignore_ascii_case(target_id)
                            {
                                tracing::warn!(
                                    expected_punch_id = %punch_id,
                                    got_punch_id = %ack.punch_id,
                                    expected_from = %target_id,
                                    got_from = %ack.from_velox_id,
                                    "mismatched cloud punch ack identity; ignoring entry"
                                );
                            } else {
                                match decrypt_with_shared_secret(
                                    &cfg.shared_secret,
                                    PUNCH_ACK_ENC_CONTEXT,
                                    &ack_aad,
                                    &ack.encrypted_payload,
                                ) {
                                    Ok(plain) => match std::str::from_utf8(&plain) {
                                        Ok(plain_str) => {
                                            match CloudPunchPayload::from_json_str(plain_str) {
                                                Ok(decoded) => {
                                                    match validate_punch_ack_targets_with_policy(
                                                        &decoded,
                                                        socket_is_v6,
                                                        now_unix_secs(),
                                                        cfg!(test),
                                                    ) {
                                                        Ok(targets) => {
                                                            host_targets = Some(targets);
                                                        }
                                                        Err(err) => {
                                                            tracing::warn!(
                                                                punch_id = %punch_id,
                                                                error = %err,
                                                                "rejected invalid or stale cloud punch ack"
                                                            );
                                                        }
                                                    }
                                                }
                                                Err(err) => {
                                                    tracing::warn!(
                                                        punch_id = %punch_id,
                                                        error = %err,
                                                        "failed to parse decrypted cloud punch ack JSON"
                                                    );
                                                }
                                            }
                                        }
                                        Err(_) => {
                                            tracing::warn!(
                                                punch_id = %punch_id,
                                                "decrypted cloud punch ack is not valid UTF-8"
                                            );
                                        }
                                    },
                                    Err(err) => {
                                        tracing::warn!(
                                            punch_id = %punch_id,
                                            error = %err,
                                            "failed to decrypt cloud punch ack; ignoring entry"
                                        );
                                    }
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(err) => {
                            tracing::debug!(error = %err, "failed to parse cloud punch-ack JSON");
                        }
                    }
                }
            }
            Ok((status @ (401 | 403), _)) => {
                return Err(format!(
                    "cloud signaling GET /api/v1/punch-ack unauthorized (HTTP {status})"
                ));
            }
            Ok((status, _)) => {
                tracing::debug!(
                    status,
                    "cloud signaling GET /api/v1/punch-ack non-200 status"
                );
            }
            Err(err) => {
                tracing::debug!(
                    error = %err,
                    "cloud signaling GET /api/v1/punch-ack transient error"
                );
            }
        }

        if host_targets.is_some() {
            break;
        }
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let sleep_for = poll_interval.min(deadline.saturating_duration_since(now));
        if sleep_for.is_zero() {
            break;
        }
        std::thread::sleep(sleep_for);
    }

    let (primary_opt, host_pub_v6) = host_targets.ok_or_else(|| {
        format!(
            "timed out waiting for cloud punch ack from {target_id} after {}ms",
            poll_deadline.as_millis()
        )
    })?;

    let (final_sock, target_pub_addr) = match primary_opt {
        Some(primary_addr) => {
            let burst_target_count = send_multi_port_punch_burst(
                &sock,
                primary_addr,
                PUNCH_BURST_COUNT,
                PUNCH_BURST_INTERVAL,
            )?;
            tracing::info!(
                target_velox_id = %target_id,
                host_pub_addr = %primary_addr,
                host_pub_v6 = ?host_pub_v6,
                nat_behavior = ?nat_behavior,
                burst_waves = PUNCH_BURST_COUNT,
                burst_targets = burst_target_count,
                local_port,
                "cloud STUN multi-port UDP pinhole burst completed; handing pre-bound socket to QUIC"
            );
            (sock, primary_addr)
        }
        None => {
            let v6_addr = host_pub_v6.ok_or_else(|| {
                "cloud punch ack missing both host pub_addr and valid pub_v6".to_owned()
            })?;
            // Reuse the exact `[::]:P` socket used for IPv6 STUN discovery when available so
            // RFC 6092 stateful IPv6 CPE firewalls allow the host's punched reply back immediately.
            let v6_sock = match v6_socket.take() {
                Some(prebound) => prebound,
                None => UdpSocket::bind(SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)))
                    .map_err(|e| format!("failed to bind IPv6 UDP socket for cloud punch: {e}"))?,
            };
            let burst_target_count = send_multi_port_punch_burst(
                &v6_sock,
                v6_addr,
                PUNCH_BURST_COUNT,
                PUNCH_BURST_INTERVAL,
            )?;
            tracing::info!(
                target_velox_id = %target_id,
                host_pub_v6 = %v6_addr,
                nat_behavior = ?nat_behavior,
                burst_waves = PUNCH_BURST_COUNT,
                burst_targets = burst_target_count,
                "cloud STUN IPv6-only UDP pinhole burst completed; handing pre-bound IPv6 socket to QUIC"
            );
            (v6_sock, v6_addr)
        }
    };

    Ok((final_sock, target_pub_addr, host_pub_v6))
}

// ============================================================================
// Native WinHTTP TLS 1.2/1.3 Transport (Zero Extra Crates)
// ============================================================================

#[cfg(windows)]
fn winhttp_request(
    parsed: &ParsedCloudUrl,
    method: &str,
    path: &str,
    headers: &[&str],
    body: Option<&[u8]>,
    max_response_bytes: usize,
) -> Result<(u16, Vec<u8>), String> {
    use windows::core::PCWSTR;
    use windows::Win32::Networking::WinHttp::{
        WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
        WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE,
        WINHTTP_FLAG_SECURE, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2,
        WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3, WINHTTP_OPEN_REQUEST_FLAGS,
        WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
        WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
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

    if let Some(b) = body {
        if b.len() > MAX_HTTP_REQUEST_BODY_BYTES {
            return Err("cloud HTTP request body exceeds 32 KiB cap".to_owned());
        }
    }

    for &h in headers {
        let stripped = h.trim_end_matches("\r\n");
        if stripped.contains('\r') || stripped.contains('\n') || stripped.contains('\0') {
            return Err("cloud HTTP header contains disallowed CRLF/NUL characters".to_owned());
        }
    }

    let ua_w = encode_wide_null(USER_AGENT);
    let raw_session = if !parsed.is_https {
        // Test-only loopback http://127.0.0.1 bypasses system WPAD/proxy discovery.
        unsafe {
            WinHttpOpen(
                PCWSTR::from_raw(ua_w.as_ptr()),
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        }
    } else {
        let s = unsafe {
            WinHttpOpen(
                PCWSTR::from_raw(ua_w.as_ptr()),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        };
        if s.is_null() {
            unsafe {
                WinHttpOpen(
                    PCWSTR::from_raw(ua_w.as_ptr()),
                    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    0,
                )
            }
        } else {
            s
        }
    };
    if raw_session.is_null() {
        return Err("WinHttpOpen failed".to_owned());
    }
    let session = WinHttpHandle(raw_session);

    let _ = unsafe {
        WinHttpSetTimeouts(
            session.0,
            HTTP_TIMEOUT_MS,
            HTTP_TIMEOUT_MS,
            HTTP_TIMEOUT_MS,
            HTTP_TIMEOUT_MS,
        )
    };

    if parsed.is_https {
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
        return Err("WinHttpConnect failed".to_owned());
    }
    let conn = WinHttpHandle(raw_conn);

    let verb_w = encode_wide_null(method);
    let path_w = encode_wide_null(path);
    let flags = if parsed.is_https {
        WINHTTP_FLAG_SECURE
    } else {
        WINHTTP_OPEN_REQUEST_FLAGS(0)
    };
    let raw_req = unsafe {
        WinHttpOpenRequest(
            conn.0,
            PCWSTR::from_raw(verb_w.as_ptr()),
            PCWSTR::from_raw(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        )
    };
    if raw_req.is_null() {
        return Err("WinHttpOpenRequest failed".to_owned());
    }
    let req = WinHttpHandle(raw_req);

    // Never follow redirects so tokens cannot leak or downgrade to non-HTTPS.
    let no_redirect = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
    unsafe {
        WinHttpSetOption(
            Some(req.0.cast_const()),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&no_redirect.to_ne_bytes()),
        )
    }
    .map_err(|e| format!("WinHttpSetOption(REDIRECT_POLICY) failed: {e}"))?;

    for &header in headers {
        let h_u16: Vec<u16> = header.encode_utf16().collect();
        unsafe {
            WinHttpAddRequestHeaders(
                req.0,
                &h_u16,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            )
        }
        .map_err(|e| format!("WinHttpAddRequestHeaders failed: {e}"))?;
    }

    let (body_ptr, body_len) = match body {
        Some(b) if !b.is_empty() => {
            let len = u32::try_from(b.len())
                .map_err(|_| "HTTP request body length overflow".to_owned())?;
            (Some(b.as_ptr().cast::<core::ffi::c_void>()), len)
        }
        _ => (None, 0),
    };

    unsafe { WinHttpSendRequest(req.0, None, body_ptr, body_len, body_len, 0) }
        .map_err(|e| format!("WinHttpSendRequest failed: {e}"))?;
    unsafe { WinHttpReceiveResponse(req.0, std::ptr::null_mut()) }
        .map_err(|e| format!("WinHttpReceiveResponse failed: {e}"))?;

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
    .map_err(|e| format!("WinHttpQueryHeaders(STATUS_CODE) failed: {e}"))?;

    let mut out = Vec::with_capacity(4096.min(max_response_bytes));
    let mut buf = [0u8; 8192];
    let read_deadline = Instant::now() + Duration::from_millis(HTTP_TIMEOUT_MS as u64);
    loop {
        if Instant::now() >= read_deadline {
            return Err("cloud HTTP response read exceeded 5s deadline".to_owned());
        }
        let mut available: u32 = 0;
        unsafe { WinHttpQueryDataAvailable(req.0, &mut available) }
            .map_err(|e| format!("WinHttpQueryDataAvailable failed: {e}"))?;
        if available == 0 {
            break;
        }
        let mut remaining = available;
        while remaining > 0 {
            if Instant::now() >= read_deadline {
                return Err("cloud HTTP response read exceeded 5s deadline".to_owned());
            }
            let budget = max_response_bytes
                .saturating_add(1)
                .saturating_sub(out.len());
            if budget == 0 {
                return Err(format!(
                    "cloud HTTP response exceeded {max_response_bytes}-byte cap"
                ));
            }
            let to_read = (remaining as usize).min(buf.len()).min(budget) as u32;
            let mut read_now: u32 = 0;
            unsafe {
                WinHttpReadData(
                    req.0,
                    buf.as_mut_ptr().cast::<core::ffi::c_void>(),
                    to_read,
                    &mut read_now,
                )
            }
            .map_err(|e| format!("WinHttpReadData failed: {e}"))?;
            if read_now == 0 {
                break;
            }
            let next_len = out.len().saturating_add(read_now as usize);
            if next_len > max_response_bytes {
                return Err(format!(
                    "cloud HTTP response exceeded {max_response_bytes}-byte cap"
                ));
            }
            out.extend_from_slice(&buf[..read_now as usize]);
            remaining = remaining.saturating_sub(read_now);
        }
    }

    let status_u16 = u16::try_from(status_code).unwrap_or(500);
    Ok((status_u16, out))
}

#[cfg(not(windows))]
fn winhttp_request(
    _parsed: &ParsedCloudUrl,
    _method: &str,
    _path: &str,
    _headers: &[&str],
    _body: Option<&[u8]>,
    _max_response_bytes: usize,
) -> Result<(u16, Vec<u8>), String> {
    Err("WinHTTP is only available on Windows".to_owned())
}

// ============================================================================
// Zero-Dependency RFC 8259 JSON Serializer & Parser
// ============================================================================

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

fn push_kv_str(out: &mut String, key: &str, val: &str, comma: bool) {
    push_json_escaped(out, key);
    out.push(':');
    push_json_escaped(out, val);
    if comma {
        out.push(',');
    }
}

enum JsonValue {
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    Array,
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
            Some(b't') => self.expect_literal(b"true", JsonValue::Bool(true)),
            Some(b'f') => self.expect_literal(b"false", JsonValue::Bool(false)),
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
        self.pos += 1;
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
        self.pos += 1;
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array);
        }
        loop {
            let _ = self.parse_value(depth)?;
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array);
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
            if !f.is_finite() {
                return Err("non-finite JSON float".to_owned());
            }
            Ok(JsonValue::Int(f as i64))
        } else {
            let n = raw
                .parse::<i64>()
                .map_err(|_| "JSON integer out of range".to_owned())?;
            Ok(JsonValue::Int(n))
        }
    }
}

fn parse_json_root(input: &str) -> Result<JsonValue, String> {
    if input.len() > MAX_HTTP_RESPONSE_BYTES {
        return Err("JSON payload exceeds 64 KiB cap".to_owned());
    }
    let mut parser = JsonParser::new(input);
    let root = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err("trailing characters after JSON document".to_owned());
    }
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use velox_core::cloud_signaling::DEFAULT_CLOUD_SIGNALING_URL;

    #[test]
    fn url_validation_enforces_https_and_rejects_external_http() {
        let default_ok =
            parse_cloud_url(DEFAULT_CLOUD_SIGNALING_URL, false).expect("default https URL valid");
        assert!(default_ok.is_https);
        assert_eq!(default_ok.host, "velox-signaling.vercel.app");
        assert_eq!(default_ok.port, 443);
        assert_eq!(default_ok.base_path, "");

        let custom_ok = parse_cloud_url("HTTPS://signal.velox.example:8443/v2/", false)
            .expect("custom https URL valid");
        assert!(custom_ok.is_https);
        assert_eq!(custom_ok.host, "signal.velox.example");
        assert_eq!(custom_ok.port, 8443);
        assert_eq!(custom_ok.base_path, "/v2");
        assert_eq!(custom_ok.endpoint_path("/api/v1/punch"), "/v2/api/v1/punch");

        // External http:// MUST always be rejected (both in prod and test mode).
        assert!(parse_cloud_url("http://velox-signaling.vercel.app", false).is_err());
        assert!(parse_cloud_url("http://velox-signaling.vercel.app", true).is_err());
        assert!(parse_cloud_url("http://192.168.1.50:8080", true).is_err());
        assert!(parse_cloud_url("http://localhost:8080", true).is_err());
        assert!(parse_cloud_url("http://127.0.0.2:8080", true).is_err());

        // Plain http://127.0.0.1 is rejected in production mode, allowed in test mode.
        assert!(parse_cloud_url("http://127.0.0.1:18080", false).is_err());
        let local_test = parse_cloud_url("http://127.0.0.1:18080", true)
            .expect("http://127.0.0.1 allowed in test mode");
        assert!(!local_test.is_https);
        assert_eq!(local_test.host, "127.0.0.1");
        assert_eq!(local_test.port, 18080);

        // Malformed / injection attempts rejected.
        assert!(parse_cloud_url("", false).is_err());
        assert!(parse_cloud_url("ftp://velox.example", false).is_err());
        assert!(parse_cloud_url("https://user@velox.example", false).is_err());
        assert!(parse_cloud_url("https://velox.example:0", false).is_err());
        assert!(parse_cloud_url("https://velox.example/a/../b", false).is_err());
        assert!(parse_cloud_url("https://velox.example\r\nX-Evil: 1", false).is_err());
    }

    #[test]
    fn parse_punch_ack_response_handles_ready_null_errors_and_size_cap() {
        let ready_json = r#"{
            "ok": true,
            "punch_ack": {
                "punch_id": "0123456789abcdef",
                "from_velox_id": "vlx-aabb-ccdd",
                "encrypted_payload": "QUFBQUFBQUFBQUFBQUFBQQ==",
                "created_at": 1735170000
            },
            "now": 1735170006
        }"#;

        let ack = parse_punch_ack_response(ready_json)
            .expect("parse ready punch-ack JSON")
            .expect("expected Some(ack)");
        assert_eq!(ack.punch_id, "0123456789abcdef");
        assert_eq!(ack.from_velox_id, "VLX-AABB-CCDD");
        assert_eq!(ack.encrypted_payload, "QUFBQUFBQUFBQUFBQUFBQQ==");
        assert_eq!(ack.created_at, 1735170000);

        // Null punch_ack means ack not yet posted by host.
        assert_eq!(
            parse_punch_ack_response(r#"{"ok":true,"punch_ack":null,"now":1735170006}"#)
                .expect("parse null punch-ack JSON"),
            None
        );

        // Error response, malformed punch_ack type, missing fields, and > 64 KiB cap fail cleanly.
        assert!(parse_punch_ack_response(r#"{"ok":false,"error":"unauthorized"}"#).is_err());
        assert!(parse_punch_ack_response(r#"{"ok":true,"punch_ack":"bad"}"#).is_err());
        assert!(parse_punch_ack_response(r#"{"ok":true,"punch_ack":[]}"#).is_err());
        assert!(
            parse_punch_ack_response(r#"{"ok":true,"punch_ack":{"punch_id":"0123456789abcdef"}}"#)
                .is_err()
        );
        let oversized = format!(
            r#"{{"ok":true,"punch_ack":null,"pad":"{}"}}"#,
            "A".repeat(MAX_HTTP_RESPONSE_BYTES + 16)
        );
        assert!(parse_punch_ack_response(&oversized).is_err());
    }

    #[test]
    fn validate_punch_ack_payload_enforces_freshness_and_strict_target_addr() {
        let now = 1_735_170_000u64;
        let base = CloudPunchPayload {
            pub_addr: Some("203.0.113.42:51820".to_owned()),
            pub_v6: None,
            lan_ip: None,
            tailscale_ip: None,
            port: 47984,
            ts_unix: now,
            pin: None,
        };
        // Valid IPv4 within +/-60s skew window.
        assert_eq!(
            validate_punch_ack_payload_with_policy(&base, false, now, false)
                .expect("valid IPv4 pub_addr"),
            "203.0.113.42:51820".parse::<SocketAddr>().expect("addr")
        );
        assert!(validate_punch_ack_payload_with_policy(
            &CloudPunchPayload {
                ts_unix: now - 60,
                ..base.clone()
            },
            false,
            now,
            false
        )
        .is_ok());
        assert!(validate_punch_ack_payload_with_policy(
            &CloudPunchPayload {
                ts_unix: now + 60,
                ..base.clone()
            },
            false,
            now,
            false
        )
        .is_ok());

        // Reject ts_unix == 0 and stale/future timestamps outside +/-60s.
        for bad_ts in [0u64, now - 61, now + 61, 1] {
            let stale = CloudPunchPayload {
                ts_unix: bad_ts,
                ..base.clone()
            };
            assert!(
                validate_punch_ack_payload_with_policy(&stale, false, now, false).is_err(),
                "expected rejection for ts_unix={bad_ts}"
            );
        }

        // Reject DNS, bare IP without port, port 0, unspecified, multicast, broadcast, and loopback
        // when allow_loopback=false (production).
        for rejected_addr in [
            "",
            "evil.example:47984",
            "203.0.113.42",
            "203.0.113.42:0",
            "0.0.0.0:47984",
            "224.0.0.1:47984",
            "239.255.255.250:47984",
            "255.255.255.255:47984",
            "127.0.0.1:47984",
            "127.0.0.2:47984",
            "203.0.113.42:47984\r\n",
        ] {
            let payload = CloudPunchPayload {
                pub_addr: Some(rejected_addr.to_owned()),
                ..base.clone()
            };
            assert!(
                validate_punch_ack_payload_with_policy(&payload, false, now, false).is_err(),
                "expected rejection for pub_addr={rejected_addr:?}"
            );
        }

        // Reject IPv6 loopback, multicast, unspecified, and IPv4-mapped loopback/broadcast/multicast
        // when allow_loopback=false.
        for rejected_v6 in [
            "[::1]:47984",
            "[::]:47984",
            "[ff02::1]:47984",
            "[::ffff:127.0.0.1]:47984",
            "[::ffff:255.255.255.255]:47984",
            "[::ffff:224.0.0.1]:47984",
        ] {
            let payload = CloudPunchPayload {
                pub_addr: Some(rejected_v6.to_owned()),
                ..base.clone()
            };
            assert!(
                validate_punch_ack_payload_with_policy(&payload, true, now, false).is_err(),
                "expected IPv6 rejection for pub_addr={rejected_v6:?}"
            );
        }

        // Loopback is allowed only when allow_loopback=true (unit test policy).
        let loopback_payload = CloudPunchPayload {
            pub_addr: Some("127.0.0.1:47984".to_owned()),
            ..base.clone()
        };
        assert!(
            validate_punch_ack_payload_with_policy(&loopback_payload, false, now, true).is_ok()
        );

        // Missing pub_addr and IP-family mismatch rejected.
        let missing = CloudPunchPayload {
            pub_addr: None,
            ..base.clone()
        };
        assert!(validate_punch_ack_payload_with_policy(&missing, false, now, false).is_err());

        let wrong_family = CloudPunchPayload {
            pub_addr: Some("[2001:db8::1]:47984".to_owned()),
            ..base.clone()
        };
        assert!(validate_punch_ack_payload_with_policy(&wrong_family, false, now, false).is_err());

        // Dual-stack pub_v6 validation extracts valid global IPv6 and rejects invalid/IPv4/loopback.
        let dual_stack = CloudPunchPayload {
            pub_v6: Some("[2001:db8::42]:47984".to_owned()),
            ..base.clone()
        };
        let (v4, v6) = validate_punch_ack_targets_with_policy(&dual_stack, false, now, false)
            .expect("dual-stack ack valid");
        assert_eq!(
            v4,
            Some("203.0.113.42:51820".parse::<SocketAddr>().expect("v4"))
        );
        assert_eq!(
            v6,
            Some("[2001:db8::42]:47984".parse::<SocketAddr>().expect("v6"))
        );

        let v6_only = CloudPunchPayload {
            pub_addr: None,
            pub_v6: Some("[2001:db8::99]:47984".to_owned()),
            ..base.clone()
        };
        let (v4_none, v6_only_res) =
            validate_punch_ack_targets_with_policy(&v6_only, false, now, false)
                .expect("v6-only ack valid");
        assert_eq!(v4_none, None);
        assert_eq!(
            v6_only_res,
            Some("[2001:db8::99]:47984".parse::<SocketAddr>().expect("v6"))
        );

        // Invalid / loopback / IPv4-in-pub_v6 are safely ignored while valid pub_addr remains usable.
        for bad_v6 in [
            "203.0.113.42:47984",
            "[::1]:47984",
            "[ff02::1]:47984",
            "evil.example:47984",
        ] {
            let payload = CloudPunchPayload {
                pub_v6: Some(bad_v6.to_owned()),
                ..base.clone()
            };
            let (_, extracted_v6) =
                validate_punch_ack_targets_with_policy(&payload, false, now, false)
                    .expect("valid v4 still accepted when bad v6 ignored");
            assert_eq!(extracted_v6, None, "must ignore invalid pub_v6={bad_v6}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn winhttp_loopback_enforces_64kib_cap_and_completes_e2e_cloud_punch_burst() {
        // 1. Verify WinHTTP strictly rejects > 64 KiB responses.
        let cap_listener = TcpListener::bind("127.0.0.1:0").expect("bind cap listener");
        let cap_addr = cap_listener.local_addr().expect("cap addr");
        let cap_server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = cap_listener.accept() {
                let mut req_buf = [0u8; 2048];
                let _ = stream.read(&mut req_buf);
                let big = vec![b'X'; MAX_HTTP_RESPONSE_BYTES + 1024];
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    big.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&big);
            }
        });
        let cap_url = parse_cloud_url(&format!("http://{cap_addr}"), true).expect("loopback url");
        let cap_err = winhttp_request(
            &cap_url,
            "GET",
            "/api/v1/punch-ack?punch_id=0123456789abcdef",
            &[],
            None,
            MAX_HTTP_RESPONSE_BYTES,
        )
        .expect_err("response > 64 KiB must be rejected");
        assert!(
            cap_err.contains("64 KiB") || cap_err.contains("65536"),
            "unexpected cap error: {cap_err}"
        );
        let _ = cap_server.join();

        // 2. Full end-to-end loopback test: POST /api/v1/punch -> decrypt ->
        //    GET /api/v1/punch-ack?punch_id=... (first null, then ready ack) ->
        //    decrypt & validate freshness/addr -> verify 5x VELOX_PUNCH_V1 UDP packets arrive!
        let host_udp = UdpSocket::bind("127.0.0.1:0").expect("bind simulated host UDP");
        host_udp
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("host timeout");
        let host_udp_addr = host_udp.local_addr().expect("host udp addr");

        let from_id = "VLX-1111-2222";
        let target_id = "VLX-AAAA-BBBB";
        let owner_token = "0123456789abcdef0123456789abcdef0123456789abcdef";
        let shared_secret = "ABCD-EFGH-JKLM-NPQR";

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock cloud server");
        let server_addr = listener.local_addr().expect("mock server addr");

        let server_handle = std::thread::spawn(move || {
            // Request 1: POST /api/v1/punch
            let (mut s1, _) = listener.accept().expect("accept POST");
            let mut raw1 = Vec::new();
            let mut tmp = [0u8; 4096];
            loop {
                let n = s1.read(&mut tmp).expect("read POST");
                if n == 0 {
                    break;
                }
                raw1.extend_from_slice(&tmp[..n]);
                if let Some(pos) = raw1.windows(4).position(|w| w == b"\r\n\r\n") {
                    let hdr = std::str::from_utf8(&raw1[..pos]).expect("utf8 hdr");
                    let content_len: usize = hdr
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.trim()
                                .eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    if raw1.len() >= pos + 4 + content_len {
                        let body = std::str::from_utf8(&raw1[pos + 4..pos + 4 + content_len])
                            .expect("utf8 body");
                        let JsonValue::Object(fields) =
                            parse_json_root(body).expect("parse POST JSON")
                        else {
                            panic!("expected JSON object");
                        };
                        let get_s = |key: &str| {
                            fields
                                .iter()
                                .find_map(|(k, v)| match (k.as_str(), v) {
                                    (kk, JsonValue::Str(s)) if kk == key => Some(s.clone()),
                                    _ => None,
                                })
                                .expect("missing field")
                        };
                        let punch_id = get_s("punch_id");
                        assert_eq!(punch_id.len(), 16);
                        assert_eq!(get_s("from_velox_id"), from_id);
                        assert_eq!(get_s("target_velox_id"), target_id);
                        assert_eq!(get_s("owner_token"), owner_token);

                        let aad_in = format!("{from_id}:{target_id}:{punch_id}");
                        let dec = decrypt_with_shared_secret(
                            shared_secret,
                            PUNCH_ENC_CONTEXT,
                            &aad_in,
                            &get_s("encrypted_payload"),
                        )
                        .expect("host decrypts client punch");
                        let parsed_client = CloudPunchPayload::from_json_str(
                            std::str::from_utf8(&dec).expect("utf8"),
                        )
                        .expect("client punch payload");
                        assert_eq!(
                            parsed_client.pub_addr.as_deref(),
                            Some("198.51.100.7:54321")
                        );
                        assert_eq!(
                            parsed_client.pub_v6.as_deref(),
                            Some("[2001:db8::7]:54321")
                        );
                        assert_eq!(parsed_client.pin.as_deref(), Some("1234-5678"));

                        let ok_body = format!(r#"{{"ok":true,"punch_id":"{punch_id}"}}"#);
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            ok_body.len(),
                            ok_body
                        );
                        s1.write_all(resp.as_bytes()).expect("write POST resp");

                        let expected_get_prefix =
                            format!("GET /api/v1/punch-ack?punch_id={punch_id} ");

                        // Request 2: GET /api/v1/punch-ack?punch_id=... -> pending (null)
                        let (mut s2, _) = listener.accept().expect("accept GET punch-ack #1");
                        let mut raw2 = [0u8; 4096];
                        let n2 = s2.read(&mut raw2).expect("read GET #1");
                        let req2 = std::str::from_utf8(&raw2[..n2]).expect("utf8 GET #1");
                        assert!(
                            req2.starts_with(&expected_get_prefix),
                            "expected dedicated punch-ack route, got: {req2}"
                        );
                        assert!(req2.to_ascii_lowercase().contains(&format!(
                            "x-velox-id: {}",
                            from_id.to_ascii_lowercase()
                        )));
                        assert!(req2.to_ascii_lowercase().contains(&format!(
                            "x-velox-token: {}",
                            owner_token.to_ascii_lowercase()
                        )));
                        let now_ts = now_unix_secs();
                        let pending_body = format!(r#"{{"ok":true,"punch_ack":null,"now":{now_ts}}}"#);
                        let resp2 = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            pending_body.len(),
                            pending_body
                        );
                        s2.write_all(resp2.as_bytes()).expect("write GET #1 resp");

                        // Request 3: GET /api/v1/punch-ack?punch_id=... -> ready punch_ack
                        let (mut s3, _) = listener.accept().expect("accept GET punch-ack #2");
                        let mut raw3 = [0u8; 4096];
                        let n3 = s3.read(&mut raw3).expect("read GET #2");
                        let req3 = std::str::from_utf8(&raw3[..n3]).expect("utf8 GET #2");
                        assert!(
                            req3.starts_with(&expected_get_prefix),
                            "expected dedicated punch-ack route on poll #2, got: {req3}"
                        );
                        assert!(req3.to_ascii_lowercase().contains(&format!(
                            "x-velox-id: {}",
                            from_id.to_ascii_lowercase()
                        )));
                        assert!(req3.to_ascii_lowercase().contains(&format!(
                            "x-velox-token: {}",
                            owner_token.to_ascii_lowercase()
                        )));

                        let ack_payload = CloudPunchPayload {
                            pub_addr: Some(host_udp_addr.to_string()),
                            pub_v6: Some("[2001:db8::42]:47984".to_owned()),
                            lan_ip: None,
                            tailscale_ip: None,
                            port: host_udp_addr.port(),
                            ts_unix: now_unix_secs(),
                            pin: None,
                        };
                        let ack_aad = format!("{target_id}:{from_id}:{punch_id}");
                        let enc_ack = encrypt_with_shared_secret(
                            shared_secret,
                            PUNCH_ACK_ENC_CONTEXT,
                            &ack_aad,
                            ack_payload.to_json_string().as_bytes(),
                        )
                        .expect("encrypt ack");
                        let ack_body = format!(
                            r#"{{"ok":true,"punch_ack":{{"punch_id":"{punch_id}","from_velox_id":"{target_id}","encrypted_payload":"{enc_ack}","created_at":{now_ts}}},"now":{now_ts}}}"#
                        );
                        let resp3 = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            ack_body.len(),
                            ack_body
                        );
                        s3.write_all(resp3.as_bytes()).expect("write GET #2 resp");
                        break;
                    }
                }
            }
        });

        let cfg = CloudPunchConfig {
            cloud_url: format!("http://{server_addr}"),
            from_velox_id: from_id.to_owned(),
            owner_token: owner_token.to_owned(),
            target_velox_id: target_id.to_owned(),
            shared_secret: shared_secret.to_owned(),
            local_lan_ip: Some("192.168.1.50".to_owned()),
            local_tailscale_ip: None,
            pin_opt: Some("1234-5678".to_owned()),
        };
        let parsed_url = parse_cloud_url(&cfg.cloud_url, true).expect("parse loopback");
        let client_sock = UdpSocket::bind("127.0.0.1:0").expect("bind client sock");
        let client_local = client_sock.local_addr().expect("client local");

        let mut unused_v6: Option<UdpSocket> = None;
        let (returned_sock, returned_host, returned_v6) =
            prepare_cloud_punched_socket_with_endpoint(
                &parsed_url,
                from_id,
                owner_token,
                target_id,
                &cfg,
                client_sock,
                &mut unused_v6,
                "198.51.100.7:54321".parse().expect("pub addr"),
                Some("[2001:db8::7]:54321".parse().expect("pub v6")),
                NatBehavior::EndpointIndependent,
                Duration::from_millis(50),
                Duration::from_secs(2),
            )
            .expect("end-to-end cloud punch succeeds");

        assert_eq!(returned_host, host_udp_addr);
        assert_eq!(
            returned_v6,
            Some("[2001:db8::42]:47984".parse().expect("host v6"))
        );
        assert_eq!(
            returned_sock.local_addr().expect("returned local"),
            client_local
        );

        let mut buf = [0u8; 64];
        for _ in 0..PUNCH_BURST_COUNT {
            let (len, src) = host_udp.recv_from(&mut buf).expect("recv punch datagram");
            assert_eq!(&buf[..len], VELOX_PUNCH_MAGIC);
            assert_eq!(src, client_local);
        }

        server_handle.join().expect("mock server thread clean");
    }

    #[test]
    fn v021_timing_constants_and_multi_port_burst_reach_primary_and_neighbor_ports() {
        assert_eq!(POLL_INTERVAL, Duration::from_millis(350));
        assert_eq!(POLL_DEADLINE, Duration::from_millis(9_000));
        assert_eq!(PUNCH_BURST_COUNT, 8);
        assert_eq!(PUNCH_BURST_INTERVAL, Duration::from_millis(30));
        #[cfg(windows)]
        assert_eq!(USER_AGENT, "Velox-Client/0.22.0");

        // Bind a primary socket and an adjacent (+1) neighbor socket to prove the multi-port burst
        // hits both primary and port-shifted neighbor targets across all 8 waves.
        let mut pair: Option<(UdpSocket, UdpSocket)> = None;
        for _ in 0..64 {
            let primary = UdpSocket::bind("127.0.0.1:0").expect("bind primary");
            let p = primary.local_addr().expect("primary addr").port();
            if p < 65_530 {
                if let Ok(neighbor) = UdpSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, p + 1)))
                {
                    pair = Some((primary, neighbor));
                    break;
                }
            }
        }
        let (primary, neighbor) = pair.expect("bind adjacent loopback UDP ports");
        primary
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("primary timeout");
        neighbor
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("neighbor timeout");
        let primary_addr = primary.local_addr().expect("primary addr");

        let sender = UdpSocket::bind("127.0.0.1:0").expect("bind sender");
        let sender_addr = sender.local_addr().expect("sender addr");
        let targets_hit = send_multi_port_punch_burst(
            &sender,
            primary_addr,
            PUNCH_BURST_COUNT,
            Duration::from_millis(1),
        )
        .expect("multi-port burst succeeds");
        assert_eq!(targets_hit, punch_neighbor_targets(primary_addr).len());

        let mut buf = [0u8; 64];
        for _ in 0..PUNCH_BURST_COUNT {
            let (len_p, src_p) = primary.recv_from(&mut buf).expect("recv primary");
            assert_eq!(&buf[..len_p], VELOX_PUNCH_MAGIC);
            assert_eq!(src_p, sender_addr);

            let (len_n, src_n) = neighbor.recv_from(&mut buf).expect("recv neighbor +1");
            assert_eq!(&buf[..len_n], VELOX_PUNCH_MAGIC);
            assert_eq!(src_n, sender_addr);
        }
    }
}
