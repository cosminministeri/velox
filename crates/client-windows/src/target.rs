use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

use thiserror::Error;

const MAX_HOSTNAME_LEN: usize = 253;
const MAX_LABEL_LEN: usize = 63;
const MAX_ZONE_ID_LEN: usize = 64;

/// Parsed remote host endpoint (IPv4, hostname, or IPv6 with optional zone ID) and UDP/QUIC port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetEndpoint {
    pub host: String,
    pub port: u16,
}

impl fmt::Display for TargetEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.host.contains(':') {
            write!(f, "[{}]:{}", self.host, self.port)
        } else {
            write!(f, "{}:{}", self.host, self.port)
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TargetParseError {
    #[error("target host must not be empty")]
    EmptyHost,
    #[error("target contains whitespace or control characters")]
    InvalidCharacter,
    #[error("malformed IPv6 brackets in target")]
    MalformedBrackets,
    #[error("invalid target host: {0}")]
    InvalidHost(String),
    #[error("missing port after ':'")]
    MissingPort,
    #[error("invalid target port: {0}")]
    InvalidPort(String),
    #[error("target port must be in 1..=65535 (port 0 is invalid)")]
    ZeroPort,
}

/// Parses a remote target endpoint supporting IPv4, RFC 1123 hostnames, bracketed IPv6
/// (with optional `%zone` and `:port`), and unbracketed IPv6 (using `default_port`).
pub fn parse_target(raw: &str, default_port: u16) -> Result<TargetEndpoint, TargetParseError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(TargetParseError::EmptyHost);
    }

    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(TargetParseError::InvalidCharacter);
    }

    if let Some(after_open) = trimmed.strip_prefix('[') {
        let Some((host_part, rest)) = after_open.split_once(']') else {
            return Err(TargetParseError::MalformedBrackets);
        };
        if host_part.contains('[') || rest.contains(['[', ']']) {
            return Err(TargetParseError::MalformedBrackets);
        }
        let port_str = if rest.is_empty() {
            None
        } else if let Some(after_colon) = rest.strip_prefix(':') {
            Some(after_colon)
        } else {
            return Err(TargetParseError::MalformedBrackets);
        };

        if host_part.is_empty() {
            return Err(TargetParseError::EmptyHost);
        }
        if !is_valid_ipv6_with_optional_zone(host_part) {
            return Err(TargetParseError::InvalidHost(host_part.to_owned()));
        }

        let port = match port_str {
            Some(raw_port) => parse_port(raw_port)?,
            None => validate_default_port(default_port)?,
        };

        return Ok(TargetEndpoint {
            host: host_part.to_owned(),
            port,
        });
    }

    if trimmed.contains(['[', ']']) {
        return Err(TargetParseError::MalformedBrackets);
    }

    if trimmed.contains("://") || trimmed.contains(['/', '\\', '?', '#']) {
        return Err(TargetParseError::InvalidHost(trimmed.to_owned()));
    }

    let colon_count = trimmed.bytes().filter(|&b| b == b':').count();
    match colon_count {
        0 => {
            if !is_valid_ipv4_or_hostname(trimmed) {
                return Err(TargetParseError::InvalidHost(trimmed.to_owned()));
            }
            let port = validate_default_port(default_port)?;
            Ok(TargetEndpoint {
                host: trimmed.to_owned(),
                port,
            })
        }
        1 => {
            let Some((host_part, port_str)) = trimmed.split_once(':') else {
                // Unreachable when `colon_count == 1`; kept explicit to avoid `unwrap()`.
                return Err(TargetParseError::InvalidHost(trimmed.to_owned()));
            };
            if host_part.is_empty() {
                return Err(TargetParseError::EmptyHost);
            }
            if !is_valid_ipv4_or_hostname(host_part) {
                return Err(TargetParseError::InvalidHost(host_part.to_owned()));
            }
            let port = parse_port(port_str)?;
            Ok(TargetEndpoint {
                host: host_part.to_owned(),
                port,
            })
        }
        _ => {
            if !is_valid_ipv6_with_optional_zone(trimmed) {
                return Err(TargetParseError::InvalidHost(trimmed.to_owned()));
            }
            let port = validate_default_port(default_port)?;
            Ok(TargetEndpoint {
                host: trimmed.to_owned(),
                port,
            })
        }
    }
}

fn validate_default_port(default_port: u16) -> Result<u16, TargetParseError> {
    if default_port == 0 {
        return Err(TargetParseError::ZeroPort);
    }
    Ok(default_port)
}

fn parse_port(port_str: &str) -> Result<u16, TargetParseError> {
    if port_str.is_empty() {
        return Err(TargetParseError::MissingPort);
    }
    if !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(TargetParseError::InvalidPort(port_str.to_owned()));
    }
    let port = port_str
        .parse::<u16>()
        .map_err(|_| TargetParseError::InvalidPort(port_str.to_owned()))?;
    if port == 0 {
        return Err(TargetParseError::ZeroPort);
    }
    Ok(port)
}

fn is_routable_ipv4(ip: Ipv4Addr) -> bool {
    !ip.is_unspecified() && !ip.is_multicast() && !ip.is_broadcast()
}

fn is_routable_ipv6(addr: Ipv6Addr) -> bool {
    if let Some(v4) = addr.to_ipv4_mapped() {
        return is_routable_ipv4(v4);
    }
    !addr.is_unspecified() && !addr.is_multicast()
}

fn is_valid_ipv6_with_optional_zone(host: &str) -> bool {
    match host.split_once('%') {
        Some((addr, zone)) => addr.parse::<Ipv6Addr>().is_ok_and(is_routable_ipv6) && is_valid_zone_id(zone),
        None => host.parse::<Ipv6Addr>().is_ok_and(is_routable_ipv6),
    }
}

fn is_valid_zone_id(zone: &str) -> bool {
    !zone.is_empty()
        && zone.len() <= MAX_ZONE_ID_LEN
        && zone
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
        && zone.bytes().any(|b| b.is_ascii_alphanumeric())
}

fn is_valid_ipv4_or_hostname(host: &str) -> bool {
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return is_routable_ipv4(ip);
    }
    is_valid_hostname(host)
}

fn is_valid_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > MAX_HOSTNAME_LEN {
        return false;
    }

    let mut last_label = "";
    for label in host.split('.') {
        if label.is_empty() || label.len() > MAX_LABEL_LEN {
            return false;
        }
        if label.starts_with('-') || label.ends_with('-') {
            return false;
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return false;
        }
        last_label = label;
    }

    // Reject all-numeric final labels (e.g. malformed IPv4 like `192.168.1.999` or `12345`).
    last_label.bytes().any(|b| !b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use velox_core::DEFAULT_PORT;

    #[test]
    fn parses_valid_ipv4_targets() {
        assert_eq!(
            parse_target("192.168.1.50", DEFAULT_PORT),
            Ok(TargetEndpoint {
                host: "192.168.1.50".to_owned(),
                port: DEFAULT_PORT,
            })
        );
        assert_eq!(
            parse_target("  192.168.1.50:47984 \r\n", 12345),
            Ok(TargetEndpoint {
                host: "192.168.1.50".to_owned(),
                port: 47984,
            })
        );
        assert_eq!(
            parse_target("127.0.0.1:1", DEFAULT_PORT),
            Ok(TargetEndpoint {
                host: "127.0.0.1".to_owned(),
                port: 1,
            })
        );
        assert_eq!(
            parse_target("10.0.0.2:65535", DEFAULT_PORT),
            Ok(TargetEndpoint {
                host: "10.0.0.2".to_owned(),
                port: 65535,
            })
        );
    }

    #[test]
    fn parses_valid_hostname_targets() {
        assert_eq!(
            parse_target("gaming-pc", DEFAULT_PORT),
            Ok(TargetEndpoint {
                host: "gaming-pc".to_owned(),
                port: DEFAULT_PORT,
            })
        );
        assert_eq!(
            parse_target("phone.local:47984", 9999),
            Ok(TargetEndpoint {
                host: "phone.local".to_owned(),
                port: 47984,
            })
        );
        assert_eq!(
            parse_target("  4k-rig.home.arpa:50000  ", DEFAULT_PORT),
            Ok(TargetEndpoint {
                host: "4k-rig.home.arpa".to_owned(),
                port: 50000,
            })
        );
        assert_eq!(
            parse_target("a", DEFAULT_PORT),
            Ok(TargetEndpoint {
                host: "a".to_owned(),
                port: DEFAULT_PORT,
            })
        );
    }

    #[test]
    fn parses_valid_ipv6_bracketed_and_unbracketed_targets() {
        let loopback_default = parse_target("[::1]", DEFAULT_PORT).expect("bracketed ::1");
        assert_eq!(
            loopback_default,
            TargetEndpoint {
                host: "::1".to_owned(),
                port: DEFAULT_PORT,
            }
        );
        assert_eq!(loopback_default.to_string(), format!("[::1]:{DEFAULT_PORT}"));

        let zoned = parse_target("[fe80::1%wlan0]:47984", 1234).expect("zoned bracketed IPv6");
        assert_eq!(
            zoned,
            TargetEndpoint {
                host: "fe80::1%wlan0".to_owned(),
                port: 47984,
            }
        );
        assert_eq!(zoned.to_string(), "[fe80::1%wlan0]:47984");

        assert_eq!(
            parse_target("[fe80::1%12]:47984", DEFAULT_PORT),
            Ok(TargetEndpoint {
                host: "fe80::1%12".to_owned(),
                port: 47984,
            })
        );
        assert_eq!(
            parse_target("::1", DEFAULT_PORT),
            Ok(TargetEndpoint {
                host: "::1".to_owned(),
                port: DEFAULT_PORT,
            })
        );
        assert_eq!(
            parse_target("  2001:db8::42  ", DEFAULT_PORT),
            Ok(TargetEndpoint {
                host: "2001:db8::42".to_owned(),
                port: DEFAULT_PORT,
            })
        );
        assert_eq!(
            parse_target("fe80::1%eth0", DEFAULT_PORT),
            Ok(TargetEndpoint {
                host: "fe80::1%eth0".to_owned(),
                port: DEFAULT_PORT,
            })
        );
        assert_eq!(
            parse_target("::ffff:192.168.1.50", DEFAULT_PORT),
            Ok(TargetEndpoint {
                host: "::ffff:192.168.1.50".to_owned(),
                port: DEFAULT_PORT,
            })
        );
    }

    #[test]
    fn rejects_empty_whitespace_and_control_characters() {
        for raw in ["", "   ", "\t\r\n", ":47984", ":", "[]", "[]:47984"] {
            assert_eq!(
                parse_target(raw, DEFAULT_PORT),
                Err(TargetParseError::EmptyHost),
                "expected EmptyHost for {raw:?}"
            );
        }

        for raw in [
            "gaming pc",
            "192.168.1.50 :47984",
            "192.168.1.50: 47984",
            "[::1] :47984",
            "host\tname",
            "host\nname",
            "host\0name",
            "host\x07",
            "host\x7f",
        ] {
            assert_eq!(
                parse_target(raw, DEFAULT_PORT),
                Err(TargetParseError::InvalidCharacter),
                "expected InvalidCharacter for {raw:?}"
            );
        }
    }

    #[test]
    fn rejects_invalid_missing_zero_and_overflow_ports() {
        assert_eq!(
            parse_target("192.168.1.50:0", DEFAULT_PORT),
            Err(TargetParseError::ZeroPort)
        );
        assert_eq!(
            parse_target("192.168.1.50:0000", DEFAULT_PORT),
            Err(TargetParseError::ZeroPort)
        );
        assert_eq!(
            parse_target("[::1]:0", DEFAULT_PORT),
            Err(TargetParseError::ZeroPort)
        );
        assert_eq!(
            parse_target("192.168.1.50", 0),
            Err(TargetParseError::ZeroPort)
        );
        assert_eq!(
            parse_target("::1", 0),
            Err(TargetParseError::ZeroPort)
        );
        assert_eq!(
            parse_target("[::1]", 0),
            Err(TargetParseError::ZeroPort)
        );

        for raw in ["host:", "192.168.1.50:", "[::1]:", "[fe80::1%wlan0]:"] {
            assert_eq!(
                parse_target(raw, DEFAULT_PORT),
                Err(TargetParseError::MissingPort),
                "expected MissingPort for {raw:?}"
            );
        }

        for raw in [
            "host:abc",
            "host:65536",
            "host:999999999999",
            "host:-1",
            "host:+47984",
            "[::1]:65536",
            "[::1]:+80",
            "[::1]:47984:80",
        ] {
            assert!(
                matches!(
                    parse_target(raw, DEFAULT_PORT),
                    Err(TargetParseError::InvalidPort(_))
                ),
                "expected InvalidPort for {raw:?}"
            );
        }
    }

    #[test]
    fn rejects_malformed_brackets() {
        for raw in [
            "[::1",
            "::1]",
            "[::1]extra",
            "[]extra",
            "[[::1]]",
            "[[::1]:47984",
            "[::1]:[47984]",
            "host[0]",
            "host]0",
        ] {
            assert_eq!(
                parse_target(raw, DEFAULT_PORT),
                Err(TargetParseError::MalformedBrackets),
                "expected MalformedBrackets for {raw:?}"
            );
        }
    }

    #[test]
    fn rejects_degenerate_and_invalid_hosts() {
        let long_label = "a".repeat(MAX_LABEL_LEN + 1);
        let long_host = format!(
            "{}.{}.{}.{}.{}",
            "a".repeat(60),
            "b".repeat(60),
            "c".repeat(60),
            "d".repeat(60),
            "e".repeat(20)
        );

        for raw in [
            "...",
            "---",
            ".",
            "-",
            "..",
            "--",
            "-host",
            "host-",
            "host..local",
            ".host",
            "host.",
            "a.-b",
            "a-.b",
            "192.168.1.999",
            "999.999.999.999",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "[::]:47984",
            "ff02::1",
            "[ff02::1]:47984",
            "::ffff:0.0.0.0",
            "::ffff:224.0.0.1",
            "[::ffff:255.255.255.255]:47984",
            "192.168.1",
            "12345",
            "host_name",
            "http://192.168.1.50",
            "user@gaming-pc",
            "[192.168.1.50]:47984",
            "[gaming-pc]:47984",
            "[fe80::1%]:47984",
            "[fe80::1%...]:47984",
            "[fe80::1%a%b]:47984",
            "[fe80::1%wlan/0]:47984",
            "fe80::1%",
            "fe80::1%wlan0:47984",
            "192.168.1.1:80:90",
            ":::",
            long_label.as_str(),
            long_host.as_str(),
        ] {
            assert!(
                matches!(
                    parse_target(raw, DEFAULT_PORT),
                    Err(TargetParseError::InvalidHost(_))
                ),
                "expected InvalidHost for {raw:?}"
            );
        }
    }

    #[test]
    fn display_formats_ipv4_hostname_and_ipv6_correctly() {
        let ipv4 = TargetEndpoint {
            host: "192.168.1.50".to_owned(),
            port: 47984,
        };
        assert_eq!(ipv4.to_string(), "192.168.1.50:47984");

        let host = TargetEndpoint {
            host: "phone.local".to_owned(),
            port: 47984,
        };
        assert_eq!(host.to_string(), "phone.local:47984");

        let ipv6 = TargetEndpoint {
            host: "::1".to_owned(),
            port: 47984,
        };
        assert_eq!(ipv6.to_string(), "[::1]:47984");
    }
}
