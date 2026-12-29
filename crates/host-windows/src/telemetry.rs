//! Host power/battery telemetry and peer network classification for Aether v2 (`TelemetryV2`).

use std::net::IpAddr;

use velox_core::{AetherDeviceTelemetry, AetherNetworkKind, AETHER_CONTROL_SCHEMA_VERSION};

/// Snapshot of the local Windows host's battery and AC power state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HostPowerTelemetry {
    pub battery_pct: Option<u8>,
    pub charging: bool,
}

/// Pure decoder for Win32 `SYSTEM_POWER_STATUS` fields (testable without hardware dependencies).
#[inline]
fn parse_system_power_status(
    ac_line_status: u8,
    battery_flag: u8,
    battery_life_percent: u8,
) -> HostPowerTelemetry {
    // Win32 `SYSTEM_POWER_STATUS`:
    // - `ACLineStatus == 1`: online / plugged into AC power
    // - `BatteryFlag & 128 != 0`: no system battery (0x80) or unknown status (0xFF)
    // - `BatteryFlag & 8 != 0`: battery currently charging (0x08)
    // - `BatteryLifePercent == 255`: unknown battery percentage
    if (battery_flag & 128) != 0 || battery_life_percent == 255 {
        HostPowerTelemetry {
            battery_pct: None,
            charging: ac_line_status == 1,
        }
    } else {
        HostPowerTelemetry {
            battery_pct: Some(battery_life_percent.min(100)),
            charging: ac_line_status == 1 || (battery_flag & 8) != 0,
        }
    }
}

/// Reads the local host's battery level and charging status via Win32 `GetSystemPowerStatus`.
///
/// Desktop PCs without a system battery return `battery_pct: None`.
pub fn read_host_power_telemetry() -> HostPowerTelemetry {
    #[cfg(windows)]
    {
        use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

        let mut status = SYSTEM_POWER_STATUS::default();
        // SAFETY: `status` is a valid, properly aligned writable `SYSTEM_POWER_STATUS` struct.
        if unsafe { GetSystemPowerStatus(&mut status) }.is_err() {
            return HostPowerTelemetry::default();
        }
        parse_system_power_status(
            status.ACLineStatus,
            status.BatteryFlag,
            status.BatteryLifePercent,
        )
    }

    #[cfg(not(windows))]
    {
        HostPowerTelemetry::default()
    }
}

/// Classifies a connected peer's transport/network path into an [`AetherNetworkKind`].
///
/// Precedence:
/// 1. `is_relayed == true` -> `AetherNetworkKind::Relay`
/// 2. IPv4 (or IPv4-mapped IPv6) inside Tailscale CGNAT `100.64.0.0/10` -> `AetherNetworkKind::Tailscale`
/// 3. RFC1918 private IPv4, loopback, link-local, or IPv6 ULA (`fc00::/7`) -> `AetherNetworkKind::Lan`
/// 4. Everything else (e.g. public WAN) -> `AetherNetworkKind::Unknown`
pub fn classify_peer_network_kind(ip: IpAddr, is_relayed: bool) -> AetherNetworkKind {
    if is_relayed {
        return AetherNetworkKind::Relay;
    }

    let normalized = match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        IpAddr::V4(v4) => IpAddr::V4(v4),
    };

    match normalized {
        IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            if a == 100 && (b & 0xC0) == 64 {
                AetherNetworkKind::Tailscale
            } else if v4.is_private() || v4.is_loopback() || v4.is_link_local() {
                AetherNetworkKind::Lan
            } else {
                AetherNetworkKind::Unknown
            }
        }
        IpAddr::V6(v6) => {
            let seg0 = v6.segments()[0];
            if v6.is_loopback() || (seg0 & 0xFFC0) == 0xFE80 || (seg0 & 0xFE00) == 0xFC00 {
                AetherNetworkKind::Lan
            } else {
                AetherNetworkKind::Unknown
            }
        }
    }
}

/// Returns the short UI badge label for an [`AetherNetworkKind`], or `None` for `Unknown`.
pub fn network_kind_badge_label(kind: AetherNetworkKind) -> Option<&'static str> {
    match kind {
        AetherNetworkKind::Lan => Some("LAN"),
        AetherNetworkKind::Wifi => Some("Wi-Fi"),
        AetherNetworkKind::Cellular => Some("5G"),
        AetherNetworkKind::Tailscale => Some("TS"),
        AetherNetworkKind::Relay => Some("Relay"),
        AetherNetworkKind::Unknown => None,
    }
}

/// Builds a validated [`AetherDeviceTelemetry`] snapshot for this host.
pub fn build_host_telemetry_snapshot(
    rtt_ms: Option<u16>,
    network_kind: AetherNetworkKind,
    wol_capable: bool,
) -> AetherDeviceTelemetry {
    let power = read_host_power_telemetry();
    AetherDeviceTelemetry {
        schema_version: AETHER_CONTROL_SCHEMA_VERSION,
        battery_pct: power.battery_pct,
        charging: power.charging,
        rtt_ms,
        network_kind,
        cpu_pct: None,
        gpu_pct: None,
        wol_capable,
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    use velox_core::{AetherNetworkKind, AETHER_CONTROL_SCHEMA_VERSION};

    use super::{
        build_host_telemetry_snapshot, classify_peer_network_kind, network_kind_badge_label,
        parse_system_power_status, HostPowerTelemetry,
    };

    #[test]
    fn classify_peer_network_kind_covers_relay_tailscale_lan_ipv4_mapped_and_wan() {
        // Relay always takes precedence regardless of underlying IP (including local bridge 127.0.0.1).
        assert_eq!(
            classify_peer_network_kind(IpAddr::V4(Ipv4Addr::LOCALHOST), true),
            AetherNetworkKind::Relay
        );
        assert_eq!(
            classify_peer_network_kind(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 5)), true),
            AetherNetworkKind::Relay
        );
        assert_eq!(
            classify_peer_network_kind(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)), true),
            AetherNetworkKind::Relay
        );

        // Tailscale CGNAT 100.64.0.0/10 (IPv4 and IPv4-mapped IPv6).
        for ip in [
            "100.64.0.1",
            "100.100.100.100",
            "100.127.255.254",
            "::ffff:100.64.12.34",
            "::ffff:100.127.0.1",
        ] {
            let parsed: IpAddr = ip.parse().expect("valid ip");
            assert_eq!(
                classify_peer_network_kind(parsed, false),
                AetherNetworkKind::Tailscale,
                "expected Tailscale for {ip}"
            );
        }

        // LAN: RFC1918, loopback, link-local, IPv4-mapped LAN, IPv6 loopback/link-local/ULA.
        for ip in [
            "127.0.0.1",
            "10.0.0.42",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.1.50",
            "169.254.10.20",
            "::ffff:192.168.1.50",
            "::ffff:127.0.0.1",
            "::ffff:169.254.1.2",
            "::1",
            "fe80::1",
            "fc00::1",
            "fd12:3456:789a::1",
        ] {
            let parsed: IpAddr = ip.parse().expect("valid ip");
            assert_eq!(
                classify_peer_network_kind(parsed, false),
                AetherNetworkKind::Lan,
                "expected Lan for {ip}"
            );
        }

        // Public WAN (including CGNAT boundaries 100.63.255.255 and 100.128.0.0).
        for ip in [
            "100.63.255.255",
            "100.128.0.0",
            "172.15.255.255",
            "172.32.0.1",
            "8.8.8.8",
            "203.0.113.10",
            "::ffff:8.8.8.8",
            "::ffff:100.128.0.1",
            "2001:4860:4860::8888",
        ] {
            let parsed: IpAddr = ip.parse().expect("valid ip");
            assert_eq!(
                classify_peer_network_kind(parsed, false),
                AetherNetworkKind::Unknown,
                "expected Unknown for WAN {ip}"
            );
        }

        // Sanity check IPv6 unspecified is Unknown.
        assert_eq!(
            classify_peer_network_kind(IpAddr::V6(Ipv6Addr::UNSPECIFIED), false),
            AetherNetworkKind::Unknown
        );
    }

    #[test]
    fn network_kind_badge_label_maps_all_variants() {
        assert_eq!(network_kind_badge_label(AetherNetworkKind::Lan), Some("LAN"));
        assert_eq!(
            network_kind_badge_label(AetherNetworkKind::Wifi),
            Some("Wi-Fi")
        );
        assert_eq!(
            network_kind_badge_label(AetherNetworkKind::Cellular),
            Some("5G")
        );
        assert_eq!(
            network_kind_badge_label(AetherNetworkKind::Tailscale),
            Some("TS")
        );
        assert_eq!(
            network_kind_badge_label(AetherNetworkKind::Relay),
            Some("Relay")
        );
        assert_eq!(network_kind_badge_label(AetherNetworkKind::Unknown), None);
    }

    #[test]
    fn build_host_telemetry_snapshot_produces_valid_aether_payload() {
        let snap = build_host_telemetry_snapshot(Some(14), AetherNetworkKind::Tailscale, true);
        assert_eq!(snap.schema_version, AETHER_CONTROL_SCHEMA_VERSION);
        assert_eq!(snap.rtt_ms, Some(14));
        assert_eq!(snap.network_kind, AetherNetworkKind::Tailscale);
        assert!(snap.wol_capable);
        assert_eq!(snap.cpu_pct, None);
        assert_eq!(snap.gpu_pct, None);
        assert!(snap.battery_pct.is_none_or(|b| b <= 100));
        assert!(snap.validate().is_ok());
    }

    #[test]
    fn parse_system_power_status_handles_desktop_laptop_and_bounds() {
        // Desktop PC without battery (BatteryFlag = 128, ACLineStatus = 1, BatteryLifePercent = 255).
        assert_eq!(
            parse_system_power_status(1, 128, 255),
            HostPowerTelemetry {
                battery_pct: None,
                charging: true,
            }
        );
        // Unknown battery status (BatteryFlag = 255, ACLineStatus = 0).
        assert_eq!(
            parse_system_power_status(0, 255, 255),
            HostPowerTelemetry {
                battery_pct: None,
                charging: false,
            }
        );
        // Laptop discharging at 64%.
        assert_eq!(
            parse_system_power_status(0, 1, 64),
            HostPowerTelemetry {
                battery_pct: Some(64),
                charging: false,
            }
        );
        // Laptop charging via BatteryFlag bit 8 even if ACLineStatus reports unknown (255).
        assert_eq!(
            parse_system_power_status(255, 8, 82),
            HostPowerTelemetry {
                battery_pct: Some(82),
                charging: true,
            }
        );
        // Out-of-range percentage (e.g. 120, not 255) clamps cleanly to 100.
        assert_eq!(
            parse_system_power_status(1, 1, 120),
            HostPowerTelemetry {
                battery_pct: Some(100),
                charging: true,
            }
        );
    }
}
