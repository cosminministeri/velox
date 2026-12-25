use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};

/// Exact byte length of an Ethernet Wake-on-LAN Magic Packet (`6 * 0xFF + 16 * 6B MAC`).
pub const WOL_MAGIC_PACKET_LEN: usize = 102;
/// Standard Wake-on-LAN UDP port (Discard).
pub const WOL_PORT_PRIMARY: u16 = 9;
/// Legacy Wake-on-LAN UDP port (Echo).
pub const WOL_PORT_SECONDARY: u16 = 7;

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

/// Sends a pure-Rust Wake-on-LAN Magic Packet (`102` bytes) on LAN broadcast
/// (`255.255.255.255:9` and `255.255.255.255:7`), plus `<subnet_bcast>:9` when
/// `directed_broadcast_ip` is a valid RFC1918 private IPv4 (or private `lan_ip`).
///
/// Never transmits to public WAN IP addresses.
pub fn send_wake_on_lan(mac: &str, directed_broadcast_ip: Option<&str>) -> Result<(), String> {
    let mac_bytes = parse_mac_bytes(mac).ok_or_else(|| "invalid unicast MAC address".to_owned())?;
    let packet = build_wol_magic_packet(mac_bytes);

    let socket =
        UdpSocket::bind("0.0.0.0:0").map_err(|e| format!("failed to bind WoL UDP socket: {e}"))?;
    socket
        .set_broadcast(true)
        .map_err(|e| format!("failed to enable UDP broadcast for WoL: {e}"))?;

    let mut sent_any = false;
    let mut last_err: Option<String> = None;

    for port in [WOL_PORT_PRIMARY, WOL_PORT_SECONDARY] {
        let target = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, port));
        match send_magic_packet_to(&socket, &packet, target) {
            Ok(()) => sent_any = true,
            Err(err) => last_err = Some(err),
        }
    }

    if let Some(directed_bcast) = directed_broadcast_ip.and_then(derive_private_directed_broadcast) {
        let target = SocketAddr::V4(SocketAddrV4::new(directed_bcast, WOL_PORT_PRIMARY));
        match send_magic_packet_to(&socket, &packet, target) {
            Ok(()) => sent_any = true,
            Err(err) => last_err = Some(err),
        }
    }

    if sent_any {
        Ok(())
    } else {
        Err(last_err.unwrap_or_else(|| "failed to send Wake-on-LAN packet".to_owned()))
    }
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
}
