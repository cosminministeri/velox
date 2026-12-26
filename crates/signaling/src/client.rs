use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;

use crate::protocol::{
    is_transient_udp_recv_error, validate_nonzero_port, SignalMessage, SignalingError,
    MAX_PRESENCE_QUERY_PEERS, MAX_RELAY_PACKET_BYTES, MAX_SIGNAL_PACKET_BYTES, RELAY_HEADER_LEN,
    RELAY_MAGIC, RELAY_TOKEN_LEN, SIGNAL_AUTH_TOKEN_LEN,
};

pub use crate::protocol::PUNCH_DATAGRAM_MAGIC;

pub const PUNCH_BURST_INTERVAL: Duration = Duration::from_millis(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PunchNotification {
    pub from_peer_id: String,
    pub from_public_addr: SocketAddr,
    pub from_local_addr: SocketAddr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagRegistrationResult {
    pub peer_id: String,
    pub user_tag: String,
    pub observed_addr: SocketAddr,
    pub ttl_secs: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagLookupResult {
    pub peer_id: String,
    pub user_tag: String,
    pub public_addr: SocketAddr,
    pub local_addr: SocketAddr,
}

fn matches_server(src: SocketAddr, server_addr: SocketAddr) -> bool {
    if server_addr.ip().is_unspecified() {
        src.port() == server_addr.port()
    } else {
        src == server_addr
    }
}

fn compute_deadline(timeout: Duration) -> Result<Instant, SignalingError> {
    if timeout.is_zero() {
        return Err(SignalingError::InvalidConfig(
            "timeout must be greater than zero",
        ));
    }
    Instant::now()
        .checked_add(timeout)
        .ok_or(SignalingError::InvalidConfig("timeout overflows clock"))
}

pub async fn register_peer(
    socket: &UdpSocket,
    server_addr: SocketAddr,
    peer_id: &str,
    local_addr: SocketAddr,
    auth_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
    timeout: Duration,
) -> Result<SocketAddr, SignalingError> {
    validate_nonzero_port(server_addr, "server_addr port must be non-zero")?;
    let deadline = compute_deadline(timeout)?;

    let request = SignalMessage::Register {
        peer_id: peer_id.to_owned(),
        local_addr,
        auth_token,
    };
    let payload = request.encode()?;
    socket.send_to(&payload, server_addr).await?;

    let mut buf = [0u8; MAX_SIGNAL_PACKET_BYTES + 1];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(SignalingError::Timeout(timeout));
        }

        let recv_res = match tokio::time::timeout(remaining, socket.recv_from(&mut buf)).await {
            Ok(res) => res,
            Err(_) => return Err(SignalingError::Timeout(timeout)),
        };

        let (len, src) = match recv_res {
            Ok(pair) => pair,
            Err(err) if is_transient_udp_recv_error(&err) => continue,
            Err(err) => return Err(SignalingError::Io(err)),
        };

        if !matches_server(src, server_addr) || len > MAX_SIGNAL_PACKET_BYTES {
            continue;
        }

        let Ok(msg) = SignalMessage::decode(&buf[..len]) else {
            continue;
        };

        match msg {
            SignalMessage::Registered {
                peer_id: resp_peer_id,
                observed_addr,
                ..
            } if resp_peer_id == peer_id => return Ok(observed_addr),
            SignalMessage::Error { message } => return Err(SignalingError::ServerError(message)),
            SignalMessage::PunchNotify { .. } => continue,
            _ => {
                return Err(SignalingError::UnexpectedResponse(
                    "expected Registered response from signaling server",
                ));
            }
        }
    }
}

pub async fn lookup_peer(
    socket: &UdpSocket,
    server_addr: SocketAddr,
    requester_id: &str,
    requester_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
    target_id: &str,
    timeout: Duration,
) -> Result<(SocketAddr, SocketAddr), SignalingError> {
    validate_nonzero_port(server_addr, "server_addr port must be non-zero")?;
    let deadline = compute_deadline(timeout)?;

    let request = SignalMessage::Lookup {
        requester_peer_id: requester_id.to_owned(),
        requester_token,
        target_peer_id: target_id.to_owned(),
    };
    let payload = request.encode()?;
    socket.send_to(&payload, server_addr).await?;

    let mut buf = [0u8; MAX_SIGNAL_PACKET_BYTES + 1];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(SignalingError::Timeout(timeout));
        }

        let recv_res = match tokio::time::timeout(remaining, socket.recv_from(&mut buf)).await {
            Ok(res) => res,
            Err(_) => return Err(SignalingError::Timeout(timeout)),
        };

        let (len, src) = match recv_res {
            Ok(pair) => pair,
            Err(err) if is_transient_udp_recv_error(&err) => continue,
            Err(err) => return Err(SignalingError::Io(err)),
        };

        if !matches_server(src, server_addr) || len > MAX_SIGNAL_PACKET_BYTES {
            continue;
        }

        let Ok(msg) = SignalMessage::decode(&buf[..len]) else {
            continue;
        };

        match msg {
            SignalMessage::PeerFound {
                peer_id,
                public_addr,
                local_addr,
            } if peer_id == target_id => return Ok((public_addr, local_addr)),
            SignalMessage::PeerNotFound { peer_id } if peer_id == target_id => {
                return Err(SignalingError::PeerNotFound(peer_id));
            }
            SignalMessage::Error { message } => return Err(SignalingError::ServerError(message)),
            SignalMessage::PunchNotify { .. } => continue,
            _ => {
                return Err(SignalingError::UnexpectedResponse(
                    "expected PeerFound or PeerNotFound response from signaling server",
                ));
            }
        }
    }
}

pub async fn recv_punch_notify(
    socket: &UdpSocket,
    server_addr: SocketAddr,
    timeout: Duration,
) -> Result<PunchNotification, SignalingError> {
    validate_nonzero_port(server_addr, "server_addr port must be non-zero")?;
    let deadline = compute_deadline(timeout)?;

    let mut buf = [0u8; MAX_SIGNAL_PACKET_BYTES + 1];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(SignalingError::Timeout(timeout));
        }

        let recv_res = match tokio::time::timeout(remaining, socket.recv_from(&mut buf)).await {
            Ok(res) => res,
            Err(_) => return Err(SignalingError::Timeout(timeout)),
        };

        let (len, src) = match recv_res {
            Ok(pair) => pair,
            Err(err) if is_transient_udp_recv_error(&err) => continue,
            Err(err) => return Err(SignalingError::Io(err)),
        };

        if !matches_server(src, server_addr) || len > MAX_SIGNAL_PACKET_BYTES {
            continue;
        }

        let Ok(msg) = SignalMessage::decode(&buf[..len]) else {
            continue;
        };

        match msg {
            SignalMessage::PunchNotify {
                from_peer_id,
                from_public_addr,
                from_local_addr,
            } => {
                return Ok(PunchNotification {
                    from_peer_id,
                    from_public_addr,
                    from_local_addr,
                });
            }
            SignalMessage::Error { message } => return Err(SignalingError::ServerError(message)),
            _ => continue,
        }
    }
}

pub async fn send_udp_punch_burst(
    socket: &UdpSocket,
    peer_addr: SocketAddr,
    attempts: u8,
) -> Result<(), SignalingError> {
    validate_nonzero_port(peer_addr, "peer_addr port must be non-zero")?;
    for idx in 0..attempts {
        socket.send_to(PUNCH_DATAGRAM_MAGIC, peer_addr).await?;
        if idx + 1 < attempts {
            tokio::time::sleep(PUNCH_BURST_INTERVAL).await;
        }
    }
    Ok(())
}

/// Encodes an `RLY1` relay datagram (`4B magic + 16B token + payload`, max 1500B).
pub fn encode_relay_datagram(
    token: [u8; RELAY_TOKEN_LEN],
    payload: &[u8],
) -> Result<Vec<u8>, SignalingError> {
    if token.iter().all(|&b| b == 0) {
        return Err(SignalingError::InvalidField(
            "relay token must not be all zeros",
        ));
    }
    let total = RELAY_HEADER_LEN.saturating_add(payload.len());
    if total > MAX_RELAY_PACKET_BYTES {
        return Err(SignalingError::PacketTooLarge {
            actual: total,
            max: MAX_RELAY_PACKET_BYTES,
        });
    }
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(RELAY_MAGIC);
    out.extend_from_slice(&token);
    out.extend_from_slice(payload);
    Ok(out)
}

/// Sends a 20-byte `RLY1` keepalive/registration packet to `relay_addr`.
pub async fn send_relay_keepalive(
    socket: &UdpSocket,
    relay_addr: SocketAddr,
    token: [u8; RELAY_TOKEN_LEN],
) -> Result<(), SignalingError> {
    validate_nonzero_port(relay_addr, "relay_addr port must be non-zero")?;
    let pkt = encode_relay_datagram(token, &[])?;
    socket.send_to(&pkt, relay_addr).await?;
    Ok(())
}

/// Checks online presence for up to 32 `peer_ids` using an existing UDP socket.
pub async fn check_presence_on_socket(
    socket: &UdpSocket,
    server_addr: SocketAddr,
    requester_id: &str,
    requester_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
    peer_ids: &[String],
    timeout: Duration,
) -> Result<Vec<(String, SocketAddr)>, SignalingError> {
    validate_nonzero_port(server_addr, "server_addr port must be non-zero")?;
    if peer_ids.len() > MAX_PRESENCE_QUERY_PEERS {
        return Err(SignalingError::InvalidField(
            "peer_ids exceeds maximum of 32 entries",
        ));
    }
    let deadline = compute_deadline(timeout)?;

    let request = SignalMessage::CheckPresence {
        requester_id: requester_id.to_owned(),
        requester_token,
        peer_ids: peer_ids.to_vec(),
    };
    let payload = request.encode()?;
    socket.send_to(&payload, server_addr).await?;

    let mut buf = [0u8; MAX_SIGNAL_PACKET_BYTES + 1];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(SignalingError::Timeout(timeout));
        }

        let recv_res = match tokio::time::timeout(remaining, socket.recv_from(&mut buf)).await {
            Ok(res) => res,
            Err(_) => return Err(SignalingError::Timeout(timeout)),
        };

        let (len, src) = match recv_res {
            Ok(pair) => pair,
            Err(err) if is_transient_udp_recv_error(&err) => continue,
            Err(err) => return Err(SignalingError::Io(err)),
        };

        if !matches_server(src, server_addr) || len > MAX_SIGNAL_PACKET_BYTES {
            continue;
        }

        let Ok(msg) = SignalMessage::decode(&buf[..len]) else {
            continue;
        };

        match msg {
            SignalMessage::PresenceStatus { online_peers } => return Ok(online_peers),
            SignalMessage::Error { message } => return Err(SignalingError::ServerError(message)),
            SignalMessage::PunchNotify { .. } => continue,
            _ => {
                return Err(SignalingError::UnexpectedResponse(
                    "expected PresenceStatus response from signaling server",
                ));
            }
        }
    }
}

/// Checks online presence for up to 32 `peer_ids` over an ephemeral UDP socket matching
/// `server_addr`'s address family.
pub async fn check_presence(
    server_addr: SocketAddr,
    requester_id: &str,
    requester_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
    peer_ids: &[String],
    timeout: Duration,
) -> Result<Vec<(String, SocketAddr)>, SignalingError> {
    validate_nonzero_port(server_addr, "server_addr port must be non-zero")?;
    if peer_ids.len() > MAX_PRESENCE_QUERY_PEERS {
        return Err(SignalingError::InvalidField(
            "peer_ids exceeds maximum of 32 entries",
        ));
    }
    let bind_addr = if server_addr.is_ipv6() {
        SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
    } else {
        SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
    };
    let socket = UdpSocket::bind(bind_addr).await?;
    check_presence_on_socket(
        &socket,
        server_addr,
        requester_id,
        requester_token,
        peer_ids,
        timeout,
    )
    .await
}

/// Performs authenticated `Lookup` and sends UDP hole-punch burst packets from the SAME
/// `socket` (preserving the exact NAT port mapping for immediate QUIC reuse). Returns
/// ordered candidate `SocketAddr`s with `public_addr` first.
pub async fn punch_and_lookup_on_socket(
    socket: &UdpSocket,
    server_addr: SocketAddr,
    requester_id: &str,
    requester_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
    target_peer_id: &str,
    timeout: Duration,
) -> Result<Vec<SocketAddr>, SignalingError> {
    let (public_addr, local_addr) = lookup_peer(
        socket,
        server_addr,
        requester_id,
        requester_token,
        target_peer_id,
        timeout,
    )
    .await?;

    let socket_is_v6 = socket.local_addr()?.is_ipv6();
    let mut candidates = Vec::with_capacity(2);
    if public_addr.is_ipv6() == socket_is_v6 {
        send_udp_punch_burst(socket, public_addr, 4).await?;
    }
    candidates.push(public_addr);

    if local_addr != public_addr {
        if local_addr.is_ipv6() == socket_is_v6 {
            let _ = send_udp_punch_burst(socket, local_addr, 2).await;
        }
        candidates.push(local_addr);
    }

    Ok(candidates)
}

/// Registers a peer alongside a globally-unique Parsec-style `Username#12345` tag.
/// If another peer already owns `user_tag`, the server assigns a guaranteed-unused 5-digit
/// code for the same username and returns it in `TagRegistrationResult::user_tag`.
pub async fn register_peer_with_tag(
    socket: &UdpSocket,
    server_addr: SocketAddr,
    peer_id: &str,
    user_tag: &str,
    local_addr: SocketAddr,
    auth_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
    timeout: Duration,
) -> Result<TagRegistrationResult, SignalingError> {
    validate_nonzero_port(server_addr, "server_addr port must be non-zero")?;
    let deadline = compute_deadline(timeout)?;

    let request = SignalMessage::RegisterTag {
        peer_id: peer_id.to_owned(),
        user_tag: user_tag.to_owned(),
        local_addr,
        auth_token,
    };
    let payload = request.encode()?;
    socket.send_to(&payload, server_addr).await?;

    let mut buf = [0u8; MAX_SIGNAL_PACKET_BYTES + 1];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(SignalingError::Timeout(timeout));
        }

        let recv_res = match tokio::time::timeout(remaining, socket.recv_from(&mut buf)).await {
            Ok(res) => res,
            Err(_) => return Err(SignalingError::Timeout(timeout)),
        };

        let (len, src) = match recv_res {
            Ok(pair) => pair,
            Err(err) if is_transient_udp_recv_error(&err) => continue,
            Err(err) => return Err(SignalingError::Io(err)),
        };

        if !matches_server(src, server_addr) || len > MAX_SIGNAL_PACKET_BYTES {
            continue;
        }

        let Ok(msg) = SignalMessage::decode(&buf[..len]) else {
            continue;
        };

        match msg {
            SignalMessage::TagRegistered {
                peer_id: resp_peer_id,
                user_tag: assigned_tag,
                observed_addr,
                ttl_secs,
            } if resp_peer_id == peer_id => {
                return Ok(TagRegistrationResult {
                    peer_id: resp_peer_id,
                    user_tag: assigned_tag,
                    observed_addr,
                    ttl_secs,
                });
            }
            SignalMessage::Error { message } => return Err(SignalingError::ServerError(message)),
            SignalMessage::PunchNotify { .. } => continue,
            _ => {
                return Err(SignalingError::UnexpectedResponse(
                    "expected TagRegistered response from signaling server",
                ));
            }
        }
    }
}

/// Resolves an online peer by its Parsec-style `Username#12345` tag (case-insensitive) and
/// triggers a `PunchNotify` to the target peer for NAT hole-punching.
pub async fn lookup_peer_by_tag(
    socket: &UdpSocket,
    server_addr: SocketAddr,
    requester_id: &str,
    requester_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
    target_tag: &str,
    timeout: Duration,
) -> Result<TagLookupResult, SignalingError> {
    validate_nonzero_port(server_addr, "server_addr port must be non-zero")?;
    let deadline = compute_deadline(timeout)?;

    let request = SignalMessage::LookupByTag {
        requester_peer_id: requester_id.to_owned(),
        requester_token,
        target_tag: target_tag.to_owned(),
    };
    let payload = request.encode()?;
    socket.send_to(&payload, server_addr).await?;

    let mut buf = [0u8; MAX_SIGNAL_PACKET_BYTES + 1];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(SignalingError::Timeout(timeout));
        }

        let recv_res = match tokio::time::timeout(remaining, socket.recv_from(&mut buf)).await {
            Ok(res) => res,
            Err(_) => return Err(SignalingError::Timeout(timeout)),
        };

        let (len, src) = match recv_res {
            Ok(pair) => pair,
            Err(err) if is_transient_udp_recv_error(&err) => continue,
            Err(err) => return Err(SignalingError::Io(err)),
        };

        if !matches_server(src, server_addr) || len > MAX_SIGNAL_PACKET_BYTES {
            continue;
        }

        let Ok(msg) = SignalMessage::decode(&buf[..len]) else {
            continue;
        };

        match msg {
            SignalMessage::PeerFoundByTag {
                peer_id,
                user_tag,
                public_addr,
                local_addr,
            } if user_tag.eq_ignore_ascii_case(target_tag) => {
                return Ok(TagLookupResult {
                    peer_id,
                    user_tag,
                    public_addr,
                    local_addr,
                });
            }
            SignalMessage::PeerNotFound { peer_id } if peer_id.eq_ignore_ascii_case(target_tag) => {
                return Err(SignalingError::PeerNotFound(peer_id));
            }
            SignalMessage::Error { message } => return Err(SignalingError::ServerError(message)),
            SignalMessage::PunchNotify { .. } => continue,
            _ => {
                return Err(SignalingError::UnexpectedResponse(
                    "expected PeerFoundByTag or PeerNotFound response from signaling server",
                ));
            }
        }
    }
}

/// Performs authenticated `LookupByTag` and sends UDP hole-punch burst packets from the SAME
/// `socket` so the NAT port mapping can be reused directly by QUIC (`send_friend_request_with_socket`).
pub async fn punch_and_lookup_by_tag_on_socket(
    socket: &UdpSocket,
    server_addr: SocketAddr,
    requester_id: &str,
    requester_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
    target_tag: &str,
    timeout: Duration,
) -> Result<(TagLookupResult, Vec<SocketAddr>), SignalingError> {
    let found = lookup_peer_by_tag(
        socket,
        server_addr,
        requester_id,
        requester_token,
        target_tag,
        timeout,
    )
    .await?;

    let socket_is_v6 = socket.local_addr()?.is_ipv6();
    let mut candidates = Vec::with_capacity(2);
    if found.public_addr.is_ipv6() == socket_is_v6 {
        send_udp_punch_burst(socket, found.public_addr, 4).await?;
    }
    candidates.push(found.public_addr);

    if found.local_addr != found.public_addr {
        if found.local_addr.is_ipv6() == socket_is_v6 {
            let _ = send_udp_punch_burst(socket, found.local_addr, 2).await;
        }
        candidates.push(found.local_addr);
    }

    Ok((found, candidates))
}

#[cfg(test)]
mod tests {
    use tokio::sync::watch;

    use super::*;
    use crate::protocol::generate_auth_token;
    use crate::server::{SignalingServer, SignalingServerConfig};

    #[tokio::test]
    async fn register_tag_collision_resolution_lookup_and_never_reissue() {
        let server = SignalingServer::bind(
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            SignalingServerConfig::default(),
        )
        .await
        .expect("bind signaling");
        let server_addr = server.local_addr();
        let (sd_tx, sd_rx) = watch::channel(false);
        let task = tokio::spawn(server.run(sd_rx));

        let sock_a = UdpSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .expect("sock A");
        let sock_b = UdpSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .expect("sock B");
        let sock_c = UdpSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .expect("sock C");

        let lan_a = SocketAddr::from((Ipv4Addr::new(192, 168, 1, 10), 47984));
        let lan_b = SocketAddr::from((Ipv4Addr::new(192, 168, 1, 20), 47984));
        let lan_c = SocketAddr::from((Ipv4Addr::new(192, 168, 1, 30), 47984));
        let tok_a = generate_auth_token().expect("tok A");
        let tok_b = generate_auth_token().expect("tok B");
        let tok_c = generate_auth_token().expect("tok C");
        let timeout = Duration::from_secs(2);

        // 1. Peer A claims Alice#12345 cleanly.
        let reg_a = register_peer_with_tag(
            &sock_a,
            server_addr,
            "VLX-AAAA-1111",
            "Alice#12345",
            lan_a,
            tok_a,
            timeout,
        )
        .await
        .expect("peer A registers tag");
        assert_eq!(reg_a.user_tag, "Alice#12345");

        // 2. Peer B tries to claim the SAME tag (different casing) -> collision resolved with fresh code!
        let reg_b = register_peer_with_tag(
            &sock_b,
            server_addr,
            "VLX-BBBB-2222",
            "alice#12345",
            lan_b,
            tok_b,
            timeout,
        )
        .await
        .expect("peer B gets non-colliding tag");
        assert!(reg_b.user_tag.starts_with("alice#"));
        assert!(!reg_b.user_tag.eq_ignore_ascii_case("Alice#12345"));

        // 3. Peer B looks up Peer A by tag (case-insensitive) -> receives PeerFoundByTag + Peer A gets PunchNotify!
        let found = lookup_peer_by_tag(
            &sock_b,
            server_addr,
            "VLX-BBBB-2222",
            tok_b,
            "ALICE#12345",
            timeout,
        )
        .await
        .expect("lookup by tag succeeds");
        assert_eq!(found.peer_id, "VLX-AAAA-1111");
        assert_eq!(found.user_tag, "Alice#12345");
        assert_eq!(found.public_addr, sock_a.local_addr().expect("addr A"));
        assert_eq!(found.local_addr, lan_a);

        let notify = recv_punch_notify(&sock_a, server_addr, timeout)
            .await
            .expect("peer A receives PunchNotify from LookupByTag");
        assert_eq!(notify.from_peer_id, "VLX-BBBB-2222");

        // 4. Peer A renames its tag to AlicePro#12345 -> old Alice#12345 is retired and NEVER re-issued to Peer C!
        let reg_a2 = register_peer_with_tag(
            &sock_a,
            server_addr,
            "VLX-AAAA-1111",
            "AlicePro#12345",
            lan_a,
            tok_a,
            timeout,
        )
        .await
        .expect("peer A updates tag");
        assert_eq!(reg_a2.user_tag, "AlicePro#12345");

        let reg_c = register_peer_with_tag(
            &sock_c,
            server_addr,
            "VLX-CCCC-3333",
            "Alice#12345",
            lan_c,
            tok_c,
            timeout,
        )
        .await
        .expect("peer C gets fresh code instead of retired tag");
        assert!(!reg_c.user_tag.eq_ignore_ascii_case("Alice#12345"));

        // 5. Lookup of unknown tag returns PeerNotFound cleanly.
        let not_found = lookup_peer_by_tag(
            &sock_b,
            server_addr,
            "VLX-BBBB-2222",
            tok_b,
            "GhostUser#00001",
            timeout,
        )
        .await
        .expect_err("unknown tag must return PeerNotFound");
        assert!(matches!(not_found, SignalingError::PeerNotFound(t) if t == "GhostUser#00001"));

        let _ = sd_tx.send(true);
        let _ = task.await;
    }
}
