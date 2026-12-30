use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::Duration;

/// Exact byte length of an Ethernet Wake-on-LAN Magic Packet (`6 * 0xFF + 16 * 6B MAC`).
pub const WOL_MAGIC_PACKET_LEN: usize = 102;
/// Standard Wake-on-LAN UDP port (Discard).
pub const WOL_PORT_PRIMARY: u16 = 9;
/// Legacy Wake-on-LAN UDP port (Echo).
pub const WOL_PORT_SECONDARY: u16 = 7;
/// Number of UDP Magic Packet bursts transmitted per Wake-on-LAN trigger for wireless/switch resilience.
pub const WOL_BURST_COUNT: usize = 3;
/// Delay in milliseconds between consecutive Wake-on-LAN bursts.
pub const WOL_BURST_INTERVAL_MS: u64 = 20;

/// Active local IPv4 LAN interface used for per-NIC Wake-on-LAN transmission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WolLanInterface {
    pub local_ip: Ipv4Addr,
    pub subnet_broadcast: Ipv4Addr,
}

#[inline]
fn is_allowed_wol_lan_ip(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local()
}

/// Computes the real IPv4 subnet directed broadcast address for a private (RFC 1918) or
/// link-local (`169.254.0.0/16`) address and prefix length in `1..=31`.
///
/// Returns `None` for public WAN IPs, Tailscale CGNAT (`100.64.0.0/10`), loopback,
/// multicast, unspecified/broadcast addresses, invalid prefix lengths (`0` or `>= 32`),
/// or overly broad masks whose broadcast would spill outside RFC 1918 / link-local space.
pub fn compute_ipv4_subnet_broadcast(ip: Ipv4Addr, prefix_len: u8) -> Option<Ipv4Addr> {
    if !is_allowed_wol_lan_ip(ip) || prefix_len == 0 || prefix_len >= 32 {
        return None;
    }
    let mask = u32::MAX << (32 - u32::from(prefix_len));
    let bcast = Ipv4Addr::from(u32::from(ip) | !mask);
    if !is_allowed_wol_lan_ip(bcast) {
        return None;
    }
    Some(bcast)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Parses a unicast Ethernet MAC address in `AA:BB:CC:DD:EE:FF` or `AA-BB-CC-DD-EE-FF` form.
///
/// Rejects mixed separators, control characters, all-zero (`00:00:00:00:00:00`),
/// broadcast (`FF:FF:FF:FF:FF:FF`), and any multicast address (`(b0 & 1) != 0`).
pub fn parse_mac_bytes(raw: &str) -> Option<[u8; 6]> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() != 17 {
        return None;
    }
    let sep = bytes[2];
    if sep != b':' && sep != b'-' {
        return None;
    }

    let mut mac = [0u8; 6];
    for (idx, slot) in mac.iter_mut().enumerate() {
        if idx > 0 && bytes[idx * 3 - 1] != sep {
            return None;
        }
        let hi = hex_nibble(bytes[idx * 3])?;
        let lo = hex_nibble(bytes[idx * 3 + 1])?;
        *slot = (hi << 4) | lo;
    }

    if mac == [0u8; 6] || mac == [0xFFu8; 6] || (mac[0] & 0x01) != 0 {
        return None;
    }
    Some(mac)
}

/// Validates and normalizes a unicast MAC address into canonical uppercase `AA:BB:CC:DD:EE:FF`.
pub fn normalize_mac_address(raw: &str) -> Option<String> {
    let m = parse_mac_bytes(raw)?;
    Some(format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        m[0], m[1], m[2], m[3], m[4], m[5]
    ))
}

/// Builds a 102-byte Wake-on-LAN Magic Packet (`6 x 0xFF` followed by `16 x mac`).
pub fn build_wol_magic_packet(mac: [u8; 6]) -> [u8; WOL_MAGIC_PACKET_LEN] {
    let mut packet = [0u8; WOL_MAGIC_PACKET_LEN];
    packet[..6].fill(0xFF);
    for i in 0..16 {
        let start = 6 + i * 6;
        packet[start..start + 6].copy_from_slice(&mac);
    }
    packet
}

/// Derives a `/24` directed broadcast IPv4 address from a strictly RFC1918 private IPv4
/// (e.g. `"192.168.1.44"` or `"192.168.1.255"` or `"10.0.5.12:47984"` -> `192.168.1.255` / `10.0.5.255`).
///
/// Always returns `None` for public WAN IPs, Tailscale CGNAT (`100.64.0.0/10`), loopback,
/// link-local, multicast, or IPv6 addresses so Wake-on-LAN traffic never leaks to WAN.
pub fn derive_private_directed_broadcast(ip_hint: &str) -> Option<Ipv4Addr> {
    if ip_hint.chars().any(char::is_control) {
        return None;
    }
    let trimmed = ip_hint.trim();
    if trimmed.is_empty() {
        return None;
    }
    let ipv4 = if let Ok(ip) = trimmed.parse::<Ipv4Addr>() {
        ip
    } else if let Ok(sock) = trimmed.parse::<SocketAddrV4>() {
        *sock.ip()
    } else {
        return None;
    };

    // `Ipv4Addr::is_private()` checks RFC 1918 strictly: 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16.
    if !ipv4.is_private() {
        return None;
    }

    let [a, b, c, _] = ipv4.octets();
    Some(Ipv4Addr::new(a, b, c, 255))
}

fn send_magic_packet_to(
    socket: &UdpSocket,
    packet: &[u8; WOL_MAGIC_PACKET_LEN],
    target: SocketAddr,
) -> Result<(), String> {
    let sent = socket
        .send_to(packet, target)
        .map_err(|e| format!("failed to send WoL packet to {target}: {e}"))?;
    if sent != WOL_MAGIC_PACKET_LEN {
        return Err(format!(
            "short WoL send to {target}: {sent}/{WOL_MAGIC_PACKET_LEN} bytes"
        ));
    }
    Ok(())
}

fn parse_wol_ip_hint(raw: &str) -> Option<Ipv4Addr> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let ipv4 = if let Ok(ip) = trimmed.parse::<Ipv4Addr>() {
        ip
    } else if let Ok(sock) = trimmed.parse::<SocketAddrV4>() {
        *sock.ip()
    } else {
        return None;
    };
    is_allowed_wol_lan_ip(ipv4).then_some(ipv4)
}

fn push_unique_target(targets: &mut Vec<SocketAddr>, ip: Ipv4Addr, port: u16) {
    let addr = SocketAddr::V4(SocketAddrV4::new(ip, port));
    if !targets.contains(&addr) {
        targets.push(addr);
    }
}

fn build_wol_targets(
    subnet_broadcasts: &[Ipv4Addr],
    ip_hint: Option<Ipv4Addr>,
) -> Vec<SocketAddr> {
    let mut targets = Vec::with_capacity(8);
    push_unique_target(&mut targets, Ipv4Addr::BROADCAST, WOL_PORT_PRIMARY);
    push_unique_target(&mut targets, Ipv4Addr::BROADCAST, WOL_PORT_SECONDARY);

    for &bcast in subnet_broadcasts {
        if is_allowed_wol_lan_ip(bcast) || bcast.is_broadcast() {
            push_unique_target(&mut targets, bcast, WOL_PORT_PRIMARY);
            push_unique_target(&mut targets, bcast, WOL_PORT_SECONDARY);
        }
    }

    if let Some(hint) = ip_hint {
        if is_allowed_wol_lan_ip(hint) {
            if let Some(hint_bcast) = compute_ipv4_subnet_broadcast(hint, 24) {
                push_unique_target(&mut targets, hint_bcast, WOL_PORT_PRIMARY);
                push_unique_target(&mut targets, hint_bcast, WOL_PORT_SECONDARY);
            }
            push_unique_target(&mut targets, hint, WOL_PORT_PRIMARY);
        }
    }

    targets
}

fn send_wol_bursts(
    bound_sockets: &[(UdpSocket, Vec<SocketAddr>)],
    packet: &[u8; WOL_MAGIC_PACKET_LEN],
    burst_count: usize,
    burst_delay: Duration,
) -> Result<usize, String> {
    let mut sent_packets = 0usize;
    let mut last_err: Option<String> = None;

    for burst in 0..burst_count {
        if burst > 0 && !burst_delay.is_zero() {
            std::thread::sleep(burst_delay);
        }
        for (socket, targets) in bound_sockets {
            for &target in targets {
                match send_magic_packet_to(socket, packet, target) {
                    Ok(()) => sent_packets += 1,
                    Err(err) => last_err = Some(err),
                }
            }
        }
    }

    if sent_packets > 0 {
        Ok(sent_packets)
    } else {
        Err(last_err.unwrap_or_else(|| "failed to send Wake-on-LAN packet".to_owned()))
    }
}

/// Sends a pure-Rust Wake-on-LAN Magic Packet (`102` bytes) in `3` spaced bursts across every
/// valid local LAN interface (`is_private() || is_link_local()`), binding a dedicated UDP socket
/// per NIC so multi-homed Windows/Android hosts (Tailscale/Hyper-V/WSL/VPN) never route WoL
/// broadcasts out the wrong adapter.
///
/// Targets deduplicated endpoints on both UDP port `9` and port `7` (`255.255.255.255`, real
/// per-NIC `subnet_broadcast`, plus `/24` directed broadcast and unicast port `9` for a valid
/// RFC 1918 / link-local `ip_hint`). Falls back to `0.0.0.0:0` when `ifaces` is empty or every
/// per-NIC bind fails. Never transmits to public WAN, CGNAT, or multicast IP addresses.
pub fn send_wake_on_lan_on_interfaces(
    mac_raw: &str,
    ip_hint: Option<Ipv4Addr>,
    ifaces: &[WolLanInterface],
) -> Result<usize, String> {
    let mac_bytes =
        parse_mac_bytes(mac_raw).ok_or_else(|| "invalid unicast MAC address".to_owned())?;
    let packet = build_wol_magic_packet(mac_bytes);

    let mut unique_ifaces: Vec<(Ipv4Addr, Vec<Ipv4Addr>)> = Vec::new();
    for iface in ifaces {
        if !is_allowed_wol_lan_ip(iface.local_ip) {
            continue;
        }
        let valid_bcast = (is_allowed_wol_lan_ip(iface.subnet_broadcast)
            || iface.subnet_broadcast.is_broadcast())
        .then_some(iface.subnet_broadcast);
        if let Some((_, bcasts)) = unique_ifaces
            .iter_mut()
            .find(|(ip, _)| *ip == iface.local_ip)
        {
            if let Some(b) = valid_bcast {
                if !bcasts.contains(&b) {
                    bcasts.push(b);
                }
            }
        } else {
            let mut bcasts = Vec::new();
            if let Some(b) = valid_bcast {
                bcasts.push(b);
            }
            unique_ifaces.push((iface.local_ip, bcasts));
        }
    }

    let mut bound_sockets: Vec<(UdpSocket, Vec<SocketAddr>)> = Vec::new();
    let mut last_bind_err: Option<String> = None;

    for (local_ip, bcasts) in unique_ifaces {
        let bind_addr = SocketAddrV4::new(local_ip, 0);
        match UdpSocket::bind(bind_addr) {
            Ok(socket) => match socket.set_broadcast(true) {
                Ok(()) => {
                    let targets = build_wol_targets(&bcasts, ip_hint);
                    bound_sockets.push((socket, targets));
                }
                Err(err) => {
                    last_bind_err = Some(format!(
                        "failed to enable UDP broadcast on {local_ip} for WoL: {err}"
                    ));
                }
            },
            Err(err) => {
                last_bind_err = Some(format!(
                    "failed to bind WoL UDP socket on {local_ip}: {err}"
                ));
            }
        }
    }

    if bound_sockets.is_empty() {
        let socket = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).map_err(|e| {
            let fallback_err = format!("failed to bind fallback WoL UDP socket: {e}");
            match last_bind_err {
                Some(prev) => format!("{prev}; {fallback_err}"),
                None => fallback_err,
            }
        })?;
        socket
            .set_broadcast(true)
            .map_err(|e| format!("failed to enable UDP broadcast for WoL: {e}"))?;
        let targets = build_wol_targets(&[], ip_hint);
        bound_sockets.push((socket, targets));
    }

    send_wol_bursts(
        &bound_sockets,
        &packet,
        WOL_BURST_COUNT,
        Duration::from_millis(WOL_BURST_INTERVAL_MS),
    )
}

/// Sends a pure-Rust Wake-on-LAN Magic Packet (`102` bytes) using the default interface fallback
/// (`3` spaced bursts on ports `9` and `7`, plus directed broadcast and unicast port `9` when
/// `directed_broadcast_ip` is a valid RFC 1918 / link-local IPv4).
///
/// Never transmits to public WAN IP addresses.
pub fn send_wake_on_lan(mac: &str, directed_broadcast_ip: Option<&str>) -> Result<(), String> {
    let ip_hint = directed_broadcast_ip.and_then(parse_wol_ip_hint);
    send_wake_on_lan_on_interfaces(mac, ip_hint, &[]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn parse_and_normalize_valid_mac_addresses() {
        assert_eq!(
            parse_mac_bytes("aa:bb:cc:dd:ee:ff"),
            Some([0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF])
        );
        assert_eq!(
            normalize_mac_address("aa:bb:cc:dd:ee:ff"),
            Some("AA:BB:CC:DD:EE:FF".to_owned())
        );
        assert_eq!(
            normalize_mac_address("  02-1a-2B-3c-4D-5e  "),
            Some("02:1A:2B:3C:4D:5E".to_owned())
        );
        assert_eq!(
            normalize_mac_address("D8:BB:C1:00:12:34"),
            Some("D8:BB:C1:00:12:34".to_owned())
        );
    }

    #[test]
    fn reject_invalid_zero_broadcast_and_multicast_macs() {
        for bad in [
            "",
            "00:00:00:00:00:00",
            "00-00-00-00-00-00",
            "FF:FF:FF:FF:FF:FF",
            "ff-ff-ff-ff-ff-ff",
            // Multicast bit (b0 & 1) != 0
            "01:00:5E:00:00:01",
            "33:33:00:00:00:01",
            "03:11:22:33:44:55",
            "FB:AA:BB:CC:DD:EE",
            // Mixed separators & malformed syntax
            "AA:BB-CC:DD-EE:FF",
            "AA:BB:CC:DD:EE",
            "AA:BB:CC:DD:EE:FF:00",
            "AABBCCDDEEFF",
            "GG:BB:CC:DD:EE:FF",
            "AA:BB:CC:DD:EE:F",
            "AA:BB:CC:DD:EE:FF\n",
            "AA:BB:CC:DD:EE:FF\0",
        ] {
            assert_eq!(
                parse_mac_bytes(bad),
                None,
                "expected parse_mac_bytes({bad:?}) to be None"
            );
            assert_eq!(
                normalize_mac_address(bad),
                None,
                "expected normalize_mac_address({bad:?}) to be None"
            );
        }
    }

    #[test]
    fn build_wol_magic_packet_has_exact_102_byte_layout() {
        let mac = [0x02, 0x1A, 0x2B, 0x3C, 0x4D, 0x5E];
        let pkt = build_wol_magic_packet(mac);
        assert_eq!(pkt.len(), 102);
        assert_eq!(&pkt[..6], &[0xFF; 6]);
        for i in 0..16 {
            let start = 6 + i * 6;
            assert_eq!(&pkt[start..start + 6], &mac, "mismatch at repetition {i}");
        }
    }

    #[test]
    fn derive_private_directed_broadcast_allows_rfc1918_and_blocks_wan() {
        assert_eq!(
            derive_private_directed_broadcast("192.168.1.44"),
            Some(Ipv4Addr::new(192, 168, 1, 255))
        );
        assert_eq!(
            derive_private_directed_broadcast("192.168.1.255"),
            Some(Ipv4Addr::new(192, 168, 1, 255))
        );
        assert_eq!(
            derive_private_directed_broadcast("10.20.30.40:47984"),
            Some(Ipv4Addr::new(10, 20, 30, 255))
        );
        assert_eq!(
            derive_private_directed_broadcast("172.16.5.9"),
            Some(Ipv4Addr::new(172, 16, 5, 255))
        );
        assert_eq!(
            derive_private_directed_broadcast("172.31.255.1"),
            Some(Ipv4Addr::new(172, 31, 255, 255))
        );

        for blocked in [
            "",
            "8.8.8.8",
            "1.1.1.1",
            "203.0.113.10",
            "203.0.113.10:47984",
            "100.64.10.20",  // Tailscale CGNAT (non-RFC1918)
            "127.0.0.1",     // Loopback
            "169.254.1.1",   // Link-local
            "172.15.0.1",    // Outside 172.16.0.0/12
            "172.32.0.1",    // Outside 172.16.0.0/12
            "192.169.1.1",   // Public
            "224.0.0.1",     // Multicast
            "255.255.255.255",
            "0.0.0.0",
            "::1",
            "fe80::1",
            "192.168.1.1\n",
        ] {
            assert_eq!(
                derive_private_directed_broadcast(blocked),
                None,
                "expected {blocked:?} to be rejected for directed WoL broadcast"
            );
        }
    }

    #[test]
    fn send_wake_on_lan_rejects_invalid_mac_and_loopback_receives_exact_packet() {
        assert!(send_wake_on_lan("00:00:00:00:00:00", None).is_err());
        assert!(send_wake_on_lan("FF:FF:FF:FF:FF:FF", Some("192.168.1.50")).is_err());
        assert!(send_wake_on_lan("01:00:5E:00:00:01", None).is_err());
        assert!(send_wake_on_lan("not-a-mac", None).is_err());

        // Loopback send + receive verification of exact 102-byte magic packet.
        let receiver = UdpSocket::bind("127.0.0.1:0").expect("bind loopback receiver");
        receiver
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set timeout");
        let target = receiver.local_addr().expect("receiver local_addr");

        let mac = parse_mac_bytes("02-DE-AD-BE-EF-42").expect("valid mac");
        let expected = build_wol_magic_packet(mac);
        let sender = UdpSocket::bind("127.0.0.1:0").expect("bind loopback sender");
        send_magic_packet_to(&sender, &expected, target).expect("send magic packet to loopback");

        let mut buf = [0u8; 256];
        let (n, _from) = receiver.recv_from(&mut buf).expect("recv magic packet");
        assert_eq!(n, WOL_MAGIC_PACKET_LEN);
        assert_eq!(&buf[..n], &expected[..]);
    }

    #[test]
    fn compute_ipv4_subnet_broadcast_handles_real_prefixes_and_blocks_wan() {
        // /24 standard home LAN
        assert_eq!(
            compute_ipv4_subnet_broadcast(Ipv4Addr::new(192, 168, 1, 44), 24),
            Some(Ipv4Addr::new(192, 168, 1, 255))
        );
        // /23 non-standard subnet (e.g. corporate/mesh LAN: 192.168.0.0/23 -> .1.255, .2.0/23 -> .3.255)
        assert_eq!(
            compute_ipv4_subnet_broadcast(Ipv4Addr::new(192, 168, 0, 44), 23),
            Some(Ipv4Addr::new(192, 168, 1, 255))
        );
        assert_eq!(
            compute_ipv4_subnet_broadcast(Ipv4Addr::new(192, 168, 2, 10), 23),
            Some(Ipv4Addr::new(192, 168, 3, 255))
        );
        // /16 and /12 and /8 private subnets
        assert_eq!(
            compute_ipv4_subnet_broadcast(Ipv4Addr::new(172, 16, 5, 9), 16),
            Some(Ipv4Addr::new(172, 16, 255, 255))
        );
        assert_eq!(
            compute_ipv4_subnet_broadcast(Ipv4Addr::new(172, 16, 5, 9), 12),
            Some(Ipv4Addr::new(172, 31, 255, 255))
        );
        assert_eq!(
            compute_ipv4_subnet_broadcast(Ipv4Addr::new(10, 20, 30, 40), 8),
            Some(Ipv4Addr::new(10, 255, 255, 255))
        );
        assert_eq!(
            compute_ipv4_subnet_broadcast(Ipv4Addr::new(10, 20, 30, 40), 31),
            Some(Ipv4Addr::new(10, 20, 30, 41))
        );
        // Link-local 169.254.0.0/16
        assert_eq!(
            compute_ipv4_subnet_broadcast(Ipv4Addr::new(169, 254, 10, 20), 16),
            Some(Ipv4Addr::new(169, 254, 255, 255))
        );

        // Invalid prefix lengths (/0, /32, >32) rejected.
        assert_eq!(
            compute_ipv4_subnet_broadcast(Ipv4Addr::new(192, 168, 1, 44), 0),
            None
        );
        assert_eq!(
            compute_ipv4_subnet_broadcast(Ipv4Addr::new(192, 168, 1, 44), 32),
            None
        );
        assert_eq!(
            compute_ipv4_subnet_broadcast(Ipv4Addr::new(192, 168, 1, 44), 64),
            None
        );

        // Prefix so broad that broadcast spills outside RFC1918 into public space MUST be rejected.
        assert_eq!(
            compute_ipv4_subnet_broadcast(Ipv4Addr::new(192, 168, 1, 44), 8),
            None
        );

        // Public WAN, Tailscale CGNAT, loopback, multicast, unspecified, broadcast rejected.
        for blocked in [
            Ipv4Addr::new(8, 8, 8, 8),
            Ipv4Addr::new(1, 1, 1, 1),
            Ipv4Addr::new(203, 0, 113, 10),
            Ipv4Addr::new(100, 64, 10, 20),
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::new(224, 0, 0, 1),
            Ipv4Addr::UNSPECIFIED,
            Ipv4Addr::BROADCAST,
        ] {
            assert_eq!(
                compute_ipv4_subnet_broadcast(blocked, 24),
                None,
                "expected {blocked} to be rejected by compute_ipv4_subnet_broadcast"
            );
        }
    }

    #[test]
    fn wol_target_builder_deduplicates_ports_9_and_7_and_rejects_wan_hints() {
        // /23 NIC broadcast + private hint produces deduplicated ports 9 & 7 plus unicast port 9.
        let targets = build_wol_targets(
            &[Ipv4Addr::new(192, 168, 1, 255)],
            Some(Ipv4Addr::new(192, 168, 0, 44)),
        );
        assert_eq!(
            targets,
            vec![
                SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, 9)),
                SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, 7)),
                SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 255), 9)),
                SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 255), 7)),
                SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(192, 168, 0, 255), 9)),
                SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(192, 168, 0, 255), 7)),
                SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(192, 168, 0, 44), 9)),
            ]
        );

        // Matching /24 NIC broadcast + hint deduplicates cleanly (5 targets, no duplicates).
        let dedup = build_wol_targets(
            &[Ipv4Addr::new(192, 168, 1, 255)],
            Some(Ipv4Addr::new(192, 168, 1, 44)),
        );
        assert_eq!(dedup.len(), 5);

        // WAN / CGNAT / multicast hints and spoofed WAN NIC broadcasts are NEVER included.
        for bad_ip in [
            Ipv4Addr::new(8, 8, 8, 8),
            Ipv4Addr::new(100, 64, 0, 10),
            Ipv4Addr::new(203, 0, 113, 5),
            Ipv4Addr::new(224, 0, 0, 251),
            Ipv4Addr::LOCALHOST,
        ] {
            let safe = build_wol_targets(&[bad_ip], Some(bad_ip));
            assert_eq!(
                safe,
                vec![
                    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, 9)),
                    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, 7)),
                ],
                "disallowed IP {bad_ip} must never enter WoL target list"
            );
        }
    }

    #[test]
    fn wol_multi_interface_3_burst_loopback_delivery_on_two_ports() {
        // Reject invalid MACs immediately on multi-interface entry point.
        assert!(send_wake_on_lan_on_interfaces(
            "00:00:00:00:00:00",
            Some(Ipv4Addr::new(192, 168, 1, 44)),
            &[WolLanInterface {
                local_ip: Ipv4Addr::new(192, 168, 1, 10),
                subnet_broadcast: Ipv4Addr::new(192, 168, 1, 255),
            }],
        )
        .is_err());

        // Simulate 2 bound NIC sockets delivering 3 bursts across 2 target ports (representing 9 & 7).
        let recv_port9 = UdpSocket::bind("127.0.0.1:0").expect("bind receiver port 9 stand-in");
        let recv_port7 = UdpSocket::bind("127.0.0.1:0").expect("bind receiver port 7 stand-in");
        recv_port9
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout p9");
        recv_port7
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout p7");
        let addr9 = recv_port9.local_addr().expect("addr9");
        let addr7 = recv_port7.local_addr().expect("addr7");

        let nic_a = UdpSocket::bind("127.0.0.1:0").expect("bind nic_a");
        let nic_b = UdpSocket::bind("127.0.0.1:0").expect("bind nic_b");
        let mac = parse_mac_bytes("D8:BB:C1:12:34:56").expect("valid mac");
        let expected = build_wol_magic_packet(mac);

        let bound = vec![
            (nic_a, vec![addr9, addr7]),
            (nic_b, vec![addr9, addr7]),
        ];
        let sent = send_wol_bursts(&bound, &expected, WOL_BURST_COUNT, Duration::from_millis(5))
            .expect("multi-NIC 3-burst send");
        assert_eq!(sent, WOL_BURST_COUNT * 2 * 2);

        // Expect 3 bursts * 2 NICs = 6 exact 102-byte magic packets on each receiver port.
        let mut buf = [0u8; 256];
        for (label, rx) in [("port9", &recv_port9), ("port7", &recv_port7)] {
            for i in 0..(WOL_BURST_COUNT * 2) {
                let (n, _from) = rx
                    .recv_from(&mut buf)
                    .unwrap_or_else(|e| panic!("{label} missing packet {i}: {e}"));
                assert_eq!(n, WOL_MAGIC_PACKET_LEN, "{label} packet {i} wrong length");
                assert_eq!(&buf[..n], &expected[..], "{label} packet {i} payload mismatch");
            }
        }
    }
}
