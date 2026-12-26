use std::net::SocketAddr;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const MAX_SIGNAL_PACKET_BYTES: usize = 1024;
pub const MAX_PEER_ID_LEN: usize = 64;
pub const MAX_ERROR_MESSAGE_LEN: usize = 256;
pub const MAX_PRESENCE_QUERY_PEERS: usize = 32;
pub const SIGNAL_AUTH_TOKEN_LEN: usize = 16;
pub const USER_TAG_DIGITS: usize = 5;
pub const DEFAULT_SIGNALING_PORT: u16 = 47985;
pub const DEFAULT_RELAY_PORT: u16 = 47988;
pub const PUNCH_DATAGRAM_MAGIC: &[u8] = b"VELOX_PUNCH_V1";

/// Zero-knowledge E2E UDP relay framing (`[b'R', b'L', b'Y', b'1', session_token(16B), opaque_quic...]`).
pub const RELAY_MAGIC: &[u8; 4] = b"RLY1";
pub const RELAY_TOKEN_LEN: usize = 16;
pub const RELAY_HEADER_LEN: usize = 20;
pub const MAX_RELAY_PACKET_BYTES: usize = 1500;

/// Parses and validates an `RLY1` relay datagram header (`<= 1500B`, non-zero 16-byte token).
/// Returns `(session_token, opaque_payload)` where `opaque_payload` may be empty for keepalive/registration packets.
pub fn parse_relay_header(data: &[u8]) -> Option<([u8; RELAY_TOKEN_LEN], &[u8])> {
    if !(RELAY_HEADER_LEN..=MAX_RELAY_PACKET_BYTES).contains(&data.len())
        || &data[..4] != RELAY_MAGIC
    {
        return None;
    }
    let mut token = [0u8; RELAY_TOKEN_LEN];
    token.copy_from_slice(&data[4..RELAY_HEADER_LEN]);
    if token.iter().all(|&b| b == 0) {
        return None;
    }
    Some((token, &data[RELAY_HEADER_LEN..]))
}

#[derive(Debug, Error)]
pub enum SignalingError {
    #[error("signaling packet is empty")]
    EmptyPacket,
    #[error("signaling packet too large: {actual} bytes exceeds cap of {max} bytes")]
    PacketTooLarge { actual: usize, max: usize },
    #[error("signaling wire codec error: {0}")]
    Codec(String),
    #[error("unexpected {0} trailing byte(s) after signaling message")]
    TrailingBytes(usize),
    #[error("invalid peer id: {0}")]
    InvalidPeerId(&'static str),
    #[error("invalid socket address: {0}")]
    InvalidAddress(&'static str),
    #[error("invalid signaling field: {0}")]
    InvalidField(&'static str),
    #[error("invalid signaling configuration: {0}")]
    InvalidConfig(&'static str),
    #[error("signaling I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("random generator error: {0}")]
    Rng(String),
    #[error("signaling request timed out after {0:?}")]
    Timeout(Duration),
    #[error("peer not found: {0}")]
    PeerNotFound(String),
    #[error("signaling server error: {0}")]
    ServerError(String),
    #[error("unexpected signaling response: {0}")]
    UnexpectedResponse(&'static str),
}

pub fn validate_peer_id(peer_id: &str) -> Result<(), SignalingError> {
    if peer_id.is_empty() {
        return Err(SignalingError::InvalidPeerId("peer_id must not be empty"));
    }
    if peer_id.len() > MAX_PEER_ID_LEN {
        return Err(SignalingError::InvalidPeerId(
            "peer_id exceeds maximum length of 64 bytes",
        ));
    }
    if !peer_id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(SignalingError::InvalidPeerId(
            "peer_id must contain only ASCII alphanumeric characters, '-' or '_'",
        ));
    }
    Ok(())
}

/// Parses a Parsec-style `<username>#<5digits>` tag (`3..=24` ASCII alnum/`_`/`-` starting
/// with ASCII alphanumeric, followed by `#` and exact 5 ASCII digits).
pub fn parse_user_tag(tag: &str) -> Option<(&str, &str)> {
    if tag.chars().any(char::is_control) {
        return None;
    }
    let (user, code) = tag.split_once('#')?;
    if user.len() < 3 || user.len() > 24 {
        return None;
    }
    let first = *user.as_bytes().first()?;
    if !first.is_ascii_alphanumeric() {
        return None;
    }
    if !user
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }
    if code.len() != USER_TAG_DIGITS || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((user, code))
}

pub fn validate_user_tag(tag: &str) -> Result<(), SignalingError> {
    parse_user_tag(tag)
        .map(|_| ())
        .ok_or(SignalingError::InvalidField(
            "user_tag must be <3..=24 ASCII alnum/_/- starting with alnum>#<5 digits>",
        ))
}

pub fn generate_auth_token() -> Result<[u8; SIGNAL_AUTH_TOKEN_LEN], SignalingError> {
    let mut token = [0u8; SIGNAL_AUTH_TOKEN_LEN];
    for _ in 0..4 {
        getrandom::getrandom(&mut token).map_err(|e| SignalingError::Rng(e.to_string()))?;
        if token.iter().any(|&b| b != 0) {
            return Ok(token);
        }
    }
    Err(SignalingError::Rng(
        "random generator produced all-zero auth token".to_owned(),
    ))
}

pub(crate) fn validate_auth_token(
    token: &[u8; SIGNAL_AUTH_TOKEN_LEN],
) -> Result<(), SignalingError> {
    if token.iter().all(|&b| b == 0) {
        return Err(SignalingError::InvalidField(
            "auth_token must not be all zeros",
        ));
    }
    Ok(())
}

pub(crate) fn validate_nonzero_port(
    addr: SocketAddr,
    reason: &'static str,
) -> Result<(), SignalingError> {
    if addr.port() == 0 {
        return Err(SignalingError::InvalidAddress(reason));
    }
    Ok(())
}

pub(crate) fn is_transient_udp_recv_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::WouldBlock
            | std::io::ErrorKind::Interrupted
            | std::io::ErrorKind::ConnectionReset
    ) || matches!(err.raw_os_error(), Some(10040 | 10054))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SignalMessage {
    Register {
        peer_id: String,
        local_addr: SocketAddr,
        auth_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
    },
    Registered {
        peer_id: String,
        observed_addr: SocketAddr,
        ttl_secs: u16,
    },
    Lookup {
        requester_peer_id: String,
        requester_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
        target_peer_id: String,
    },
    PeerFound {
        peer_id: String,
        public_addr: SocketAddr,
        local_addr: SocketAddr,
    },
    PunchNotify {
        from_peer_id: String,
        from_public_addr: SocketAddr,
        from_local_addr: SocketAddr,
    },
    PeerNotFound {
        peer_id: String,
    },
    Error {
        message: String,
    },
    CheckPresence {
        requester_id: String,
        requester_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
        peer_ids: Vec<String>,
    },
    PresenceStatus {
        online_peers: Vec<(String, SocketAddr)>,
    },
    RegisterTag {
        peer_id: String,
        user_tag: String,
        local_addr: SocketAddr,
        auth_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
    },
    TagRegistered {
        peer_id: String,
        user_tag: String,
        observed_addr: SocketAddr,
        ttl_secs: u16,
    },
    LookupByTag {
        requester_peer_id: String,
        requester_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
        target_tag: String,
    },
    PeerFoundByTag {
        peer_id: String,
        user_tag: String,
        public_addr: SocketAddr,
        local_addr: SocketAddr,
    },
}

impl SignalMessage {
    pub fn validate(&self) -> Result<(), SignalingError> {
        match self {
            Self::Register {
                peer_id,
                local_addr,
                auth_token,
            } => {
                validate_peer_id(peer_id)?;
                validate_nonzero_port(*local_addr, "local_addr port must be non-zero")?;
                validate_auth_token(auth_token)
            }
            Self::Registered {
                peer_id,
                observed_addr,
                ttl_secs,
            } => {
                validate_peer_id(peer_id)?;
                validate_nonzero_port(*observed_addr, "observed_addr port must be non-zero")?;
                if *ttl_secs == 0 {
                    return Err(SignalingError::InvalidField("ttl_secs must be non-zero"));
                }
                Ok(())
            }
            Self::Lookup {
                requester_peer_id,
                requester_token,
                target_peer_id,
            } => {
                validate_peer_id(requester_peer_id)?;
                validate_auth_token(requester_token)?;
                validate_peer_id(target_peer_id)
            }
            Self::PeerFound {
                peer_id,
                public_addr,
                local_addr,
            } => {
                validate_peer_id(peer_id)?;
                validate_nonzero_port(*public_addr, "public_addr port must be non-zero")?;
                validate_nonzero_port(*local_addr, "local_addr port must be non-zero")
            }
            Self::PunchNotify {
                from_peer_id,
                from_public_addr,
                from_local_addr,
            } => {
                validate_peer_id(from_peer_id)?;
                validate_nonzero_port(*from_public_addr, "from_public_addr port must be non-zero")?;
                validate_nonzero_port(*from_local_addr, "from_local_addr port must be non-zero")
            }
            Self::PeerNotFound { peer_id } => {
                if validate_peer_id(peer_id).is_ok() || validate_user_tag(peer_id).is_ok() {
                    Ok(())
                } else {
                    validate_peer_id(peer_id)
                }
            }
            Self::Error { message } => {
                if message.is_empty()
                    || message.len() > MAX_ERROR_MESSAGE_LEN
                    || message.chars().any(char::is_control)
                {
                    return Err(SignalingError::InvalidField(
                        "error message must be 1..=256 non-control characters",
                    ));
                }
                Ok(())
            }
            Self::CheckPresence {
                requester_id,
                requester_token,
                peer_ids,
            } => {
                validate_peer_id(requester_id)?;
                validate_auth_token(requester_token)?;
                if peer_ids.len() > MAX_PRESENCE_QUERY_PEERS {
                    return Err(SignalingError::InvalidField(
                        "peer_ids exceeds maximum of 32 entries",
                    ));
                }
                for peer_id in peer_ids {
                    validate_peer_id(peer_id)?;
                }
                Ok(())
            }
            Self::PresenceStatus { online_peers } => {
                if online_peers.len() > MAX_PRESENCE_QUERY_PEERS {
                    return Err(SignalingError::InvalidField(
                        "online_peers exceeds maximum of 32 entries",
                    ));
                }
                for (peer_id, _addr) in online_peers {
                    validate_peer_id(peer_id)?;
                }
                Ok(())
            }
            Self::RegisterTag {
                peer_id,
                user_tag,
                local_addr,
                auth_token,
            } => {
                validate_peer_id(peer_id)?;
                validate_user_tag(user_tag)?;
                validate_nonzero_port(*local_addr, "local_addr port must be non-zero")?;
                validate_auth_token(auth_token)
            }
            Self::TagRegistered {
                peer_id,
                user_tag,
                observed_addr,
                ttl_secs,
            } => {
                validate_peer_id(peer_id)?;
                validate_user_tag(user_tag)?;
                validate_nonzero_port(*observed_addr, "observed_addr port must be non-zero")?;
                if *ttl_secs == 0 {
                    return Err(SignalingError::InvalidField("ttl_secs must be non-zero"));
                }
                Ok(())
            }
            Self::LookupByTag {
                requester_peer_id,
                requester_token,
                target_tag,
            } => {
                validate_peer_id(requester_peer_id)?;
                validate_auth_token(requester_token)?;
                validate_user_tag(target_tag)
            }
            Self::PeerFoundByTag {
                peer_id,
                user_tag,
                public_addr,
                local_addr,
            } => {
                validate_peer_id(peer_id)?;
                validate_user_tag(user_tag)?;
                validate_nonzero_port(*public_addr, "public_addr port must be non-zero")?;
                validate_nonzero_port(*local_addr, "local_addr port must be non-zero")
            }
        }
    }

    pub fn encode(&self) -> Result<Vec<u8>, SignalingError> {
        self.validate()?;
        let bytes =
            postcard::to_allocvec(self).map_err(|e| SignalingError::Codec(e.to_string()))?;
        if bytes.len() > MAX_SIGNAL_PACKET_BYTES {
            return Err(SignalingError::PacketTooLarge {
                actual: bytes.len(),
                max: MAX_SIGNAL_PACKET_BYTES,
            });
        }
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, SignalingError> {
        if bytes.is_empty() {
            return Err(SignalingError::EmptyPacket);
        }
        if bytes.len() > MAX_SIGNAL_PACKET_BYTES {
            return Err(SignalingError::PacketTooLarge {
                actual: bytes.len(),
                max: MAX_SIGNAL_PACKET_BYTES,
            });
        }
        let (msg, remaining): (Self, &[u8]) =
            postcard::take_from_bytes(bytes).map_err(|e| SignalingError::Codec(e.to_string()))?;
        if !remaining.is_empty() {
            return Err(SignalingError::TrailingBytes(remaining.len()));
        }
        msg.validate()?;
        Ok(msg)
    }
}

pub fn encode_signal(msg: &SignalMessage) -> Result<Vec<u8>, SignalingError> {
    msg.encode()
}

pub fn decode_signal(bytes: &[u8]) -> Result<SignalMessage, SignalingError> {
    SignalMessage::decode(bytes)
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr};

    use super::*;

    fn sample_v4(port: u16) -> SocketAddr {
        SocketAddr::from((Ipv4Addr::new(192, 168, 1, 10), port))
    }

    fn sample_v6(port: u16) -> SocketAddr {
        SocketAddr::from((Ipv6Addr::LOCALHOST, port))
    }

    #[test]
    fn roundtrip_all_signal_message_variants() {
        let token_a = [0x11u8; SIGNAL_AUTH_TOKEN_LEN];
        let token_b = [0x22u8; SIGNAL_AUTH_TOKEN_LEN];
        let messages = [
            SignalMessage::Register {
                peer_id: "host_pc-01".to_owned(),
                local_addr: sample_v4(47984),
                auth_token: token_a,
            },
            SignalMessage::Registered {
                peer_id: "host_pc-01".to_owned(),
                observed_addr: sample_v4(52341),
                ttl_secs: 60,
            },
            SignalMessage::Lookup {
                requester_peer_id: "android-client_1".to_owned(),
                requester_token: token_b,
                target_peer_id: "host_pc-01".to_owned(),
            },
            SignalMessage::PeerFound {
                peer_id: "host_pc-01".to_owned(),
                public_addr: sample_v6(52341),
                local_addr: sample_v4(47984),
            },
            SignalMessage::PunchNotify {
                from_peer_id: "android-client_1".to_owned(),
                from_public_addr: sample_v4(60001),
                from_local_addr: sample_v4(47984),
            },
            SignalMessage::PeerNotFound {
                peer_id: "missing_peer".to_owned(),
            },
            SignalMessage::Error {
                message: "peer table capacity reached".to_owned(),
            },
            SignalMessage::CheckPresence {
                requester_id: "VLX-1111-2222".to_owned(),
                requester_token: token_a,
                peer_ids: vec!["VLX-AAAA-BBBB".to_owned(), "VLX-CCCC-DDDD".to_owned()],
            },
            SignalMessage::PresenceStatus {
                online_peers: vec![("VLX-AAAA-BBBB".to_owned(), sample_v4(52341))],
            },
            SignalMessage::RegisterTag {
                peer_id: "VLX-1111-2222".to_owned(),
                user_tag: "Alice#12345".to_owned(),
                local_addr: sample_v4(47984),
                auth_token: token_a,
            },
            SignalMessage::TagRegistered {
                peer_id: "VLX-1111-2222".to_owned(),
                user_tag: "Alice#12345".to_owned(),
                observed_addr: sample_v4(52341),
                ttl_secs: 60,
            },
            SignalMessage::LookupByTag {
                requester_peer_id: "VLX-3333-4444".to_owned(),
                requester_token: token_b,
                target_tag: "Alice#12345".to_owned(),
            },
            SignalMessage::PeerFoundByTag {
                peer_id: "VLX-1111-2222".to_owned(),
                user_tag: "Alice#12345".to_owned(),
                public_addr: sample_v4(52341),
                local_addr: sample_v4(47984),
            },
            SignalMessage::PeerNotFound {
                peer_id: "Alice#99999".to_owned(),
            },
        ];

        for msg in messages {
            let encoded = encode_signal(&msg).expect("valid message encodes");
            assert!(encoded.len() <= MAX_SIGNAL_PACKET_BYTES);
            let decoded = decode_signal(&encoded).expect("valid message decodes");
            assert_eq!(msg, decoded);
        }
    }

    #[test]
    fn rejects_empty_oversized_and_trailing_bytes() {
        assert!(matches!(
            decode_signal(&[]),
            Err(SignalingError::EmptyPacket)
        ));

        let oversized = vec![0u8; MAX_SIGNAL_PACKET_BYTES + 1];
        assert!(matches!(
            decode_signal(&oversized),
            Err(SignalingError::PacketTooLarge {
                actual: 1025,
                max: MAX_SIGNAL_PACKET_BYTES
            })
        ));

        let valid = SignalMessage::PeerNotFound {
            peer_id: "peer-a".to_owned(),
        };
        let mut with_trailing = encode_signal(&valid).expect("valid message encodes");
        with_trailing.push(0xAA);
        assert!(matches!(
            decode_signal(&with_trailing),
            Err(SignalingError::TrailingBytes(1))
        ));
    }

    #[test]
    fn validates_peer_id_and_ports() {
        let max_id = "a".repeat(MAX_PEER_ID_LEN);
        assert!(validate_peer_id(&max_id).is_ok());
        assert!(validate_peer_id("A").is_ok());
        assert!(validate_peer_id("peer_1-OK").is_ok());

        for bad in ["", "bad peer", "bad/peer", "bad:peer", "peer\n", "p\u{00E9}er"] {
            assert!(
                matches!(validate_peer_id(bad), Err(SignalingError::InvalidPeerId(_))),
                "expected invalid peer_id for {bad:?}"
            );
        }
        let too_long = "a".repeat(MAX_PEER_ID_LEN + 1);
        assert!(matches!(
            validate_peer_id(&too_long),
            Err(SignalingError::InvalidPeerId(_))
        ));

        let zero_port_reg = SignalMessage::Register {
            peer_id: "peer-a".to_owned(),
            local_addr: sample_v4(0),
            auth_token: [1u8; SIGNAL_AUTH_TOKEN_LEN],
        };
        assert!(matches!(
            zero_port_reg.validate(),
            Err(SignalingError::InvalidAddress(_))
        ));

        let zero_token_reg = SignalMessage::Register {
            peer_id: "peer-a".to_owned(),
            local_addr: sample_v4(47984),
            auth_token: [0u8; SIGNAL_AUTH_TOKEN_LEN],
        };
        assert!(matches!(
            zero_token_reg.validate(),
            Err(SignalingError::InvalidField(_))
        ));

        let zero_token_lookup = SignalMessage::Lookup {
            requester_peer_id: "peer-a".to_owned(),
            requester_token: [0u8; SIGNAL_AUTH_TOKEN_LEN],
            target_peer_id: "peer-b".to_owned(),
        };
        assert!(matches!(
            zero_token_lookup.validate(),
            Err(SignalingError::InvalidField(_))
        ));

        let zero_ttl = SignalMessage::Registered {
            peer_id: "peer-a".to_owned(),
            observed_addr: sample_v4(1234),
            ttl_secs: 0,
        };
        assert!(matches!(
            zero_ttl.validate(),
            Err(SignalingError::InvalidField(_))
        ));

        let bad_error = SignalMessage::Error {
            message: "bad\nline".to_owned(),
        };
        assert!(matches!(
            bad_error.validate(),
            Err(SignalingError::InvalidField(_))
        ));

        let too_many_presence = SignalMessage::CheckPresence {
            requester_id: "peer-a".to_owned(),
            requester_token: [1u8; SIGNAL_AUTH_TOKEN_LEN],
            peer_ids: (0..=MAX_PRESENCE_QUERY_PEERS)
                .map(|i| format!("peer-{i}"))
                .collect(),
        };
        assert!(matches!(
            too_many_presence.validate(),
            Err(SignalingError::InvalidField(_))
        ));

        let masked_presence = SignalMessage::PresenceStatus {
            online_peers: vec![(
                "peer-b".to_owned(),
                SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
            )],
        };
        assert!(masked_presence.validate().is_ok());

        let bad_peer_presence = SignalMessage::PresenceStatus {
            online_peers: vec![("bad peer".to_owned(), sample_v4(0))],
        };
        assert!(matches!(
            bad_peer_presence.validate(),
            Err(SignalingError::InvalidPeerId(_))
        ));

        assert!(validate_user_tag("Alice#12345").is_ok());
        assert!(validate_user_tag("A1_-b#00000").is_ok());
        for bad_tag in [
            "ab#12345",
            "_abc#12345",
            "Alice#1234",
            "Alice#123456",
            "Alice#12a45",
            "Alice #12345",
            "Alice#12345\n",
            &format!("{}#12345", "a".repeat(25)),
        ] {
            assert!(
                matches!(
                    validate_user_tag(bad_tag),
                    Err(SignalingError::InvalidField(_))
                ),
                "expected invalid user_tag for {bad_tag:?}"
            );
        }
    }
}
