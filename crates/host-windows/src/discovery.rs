use std::collections::HashMap;
use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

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
    pub lan_ip: String,
    pub tailscale_ip: Option<String>,
    pub port: u16,
    pub shutdown: Arc<AtomicBool>,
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
    build_discovery_response_json_with_velox_id(host_name, None, lan_ip, tailscale_ip, port, peers)
}

/// Builds a compact discovery JSON response optionally advertising this host's `velox_id`.
pub fn build_discovery_response_json_with_velox_id(
    host_name: &str,
    velox_id: Option<&str>,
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
    tailscale_payload: Vec<u8>,
    lan_payload: Vec<u8>,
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

                let refresh = cached.as_ref().is_none_or(|c| {
                    now.saturating_duration_since(c.refreshed_at) >= PEER_CACHE_TTL
                });
                if refresh {
                    let (live_lan_ip, live_ts_ip) = network_provider();
                    let peers = peer_provider(live_ts_ip.as_deref());
                    let tailscale_payload = build_discovery_response_json_with_velox_id(
                        &config.host_name,
                        config.velox_id.as_deref(),
                        &live_lan_ip,
                        live_ts_ip.as_deref(),
                        config.port,
                        &peers,
                    );
                    // LAN queries receive only this host's endpoint (never full Tailnet inventory).
                    let lan_payload = build_discovery_response_json_with_velox_id(
                        &config.host_name,
                        config.velox_id.as_deref(),
                        &live_lan_ip,
                        live_ts_ip.as_deref(),
                        config.port,
                        &[],
                    );
                    cached = Some(CachedPayloads {
                        refreshed_at: Instant::now(),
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
    use std::sync::Arc;
    use std::time::Duration;

    use crate::tray::TailscalePeer;

    use super::{
        build_discovery_response_json, build_discovery_response_json_with_velox_id,
        is_allowed_discovery_source, is_tailscale_or_loopback_source,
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
    fn discovery_json_advertises_app_version_and_optional_velox_id() {
        let with_id = String::from_utf8(build_discovery_response_json_with_velox_id(
            "COSMIN-FISSO",
            Some("VLX-7F3A-9C1B"),
            "192.168.1.3",
            None,
            47984,
            &[],
        ))
        .expect("valid utf-8");
        assert!(with_id.len() <= MAX_RESPONSE_BYTES);
        assert!(with_id.contains(&format!(r#""app_version":"{}""#, crate::updater::APP_VERSION)));
        assert!(with_id.contains(r#""velox_id":"VLX-7F3A-9C1B""#));

        let blank_id = String::from_utf8(build_discovery_response_json_with_velox_id(
            "COSMIN-FISSO",
            Some("   "),
            "192.168.1.3",
            None,
            47984,
            &[],
        ))
        .expect("valid utf-8");
        assert!(!blank_id.contains("velox_id"));
    }
}
