use std::net::SocketAddr;
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;

use crate::protocol::{
    is_transient_udp_recv_error, validate_nonzero_port, SignalMessage, SignalingError,
    MAX_SIGNAL_PACKET_BYTES, SIGNAL_AUTH_TOKEN_LEN,
};

pub use crate::protocol::PUNCH_DATAGRAM_MAGIC;

pub const PUNCH_BURST_INTERVAL: Duration = Duration::from_millis(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PunchNotification {
    pub from_peer_id: String,
    pub from_public_addr: SocketAddr,
    pub from_local_addr: SocketAddr,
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
