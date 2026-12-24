pub mod client;
pub mod protocol;
pub mod server;

pub use client::{
    check_presence, check_presence_on_socket, lookup_peer, punch_and_lookup_on_socket,
    recv_punch_notify, register_peer, send_udp_punch_burst, PunchNotification,
    PUNCH_BURST_INTERVAL,
};
pub use protocol::{
    decode_signal, encode_signal, generate_auth_token, validate_peer_id, SignalMessage,
    SignalingError, DEFAULT_SIGNALING_PORT, MAX_ERROR_MESSAGE_LEN, MAX_PEER_ID_LEN,
    MAX_PRESENCE_QUERY_PEERS, MAX_SIGNAL_PACKET_BYTES, PUNCH_DATAGRAM_MAGIC, SIGNAL_AUTH_TOKEN_LEN,
};
pub use server::{
    SignalingServer, SignalingServerConfig, DEFAULT_MAX_PACKETS_PER_SEC_PER_IP, DEFAULT_MAX_PEERS,
    DEFAULT_MAX_PEERS_PER_IP, DEFAULT_PEER_TTL, MAX_RATE_LIMIT_ENTRIES,
};

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddr};
    use std::time::Duration;

    use tokio::net::UdpSocket;
    use tokio::sync::watch;

    use super::*;

    fn loopback_ephemeral() -> SocketAddr {
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0))
    }

    #[tokio::test]
    async fn register_lookup_and_punch_notify_roundtrip() {
        let server = SignalingServer::bind(loopback_ephemeral(), SignalingServerConfig::default())
            .await
            .expect("signaling server binds loopback");
        let server_addr = server.local_addr();

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let server_task = tokio::spawn(server.run(shutdown_rx));

        let peer_a_socket = UdpSocket::bind(loopback_ephemeral())
            .await
            .expect("peer A socket binds");
        let peer_b_socket = UdpSocket::bind(loopback_ephemeral())
            .await
            .expect("peer B socket binds");

        let peer_a_public = peer_a_socket.local_addr().expect("peer A local_addr");
        let peer_b_public = peer_b_socket.local_addr().expect("peer B local_addr");
        let peer_a_lan = SocketAddr::from((Ipv4Addr::new(192, 168, 1, 20), 47984));
        let peer_b_lan = SocketAddr::from((Ipv4Addr::new(10, 0, 0, 42), 47984));
        let token_a = generate_auth_token().expect("token A");
        let token_b = generate_auth_token().expect("token B");
        let timeout = Duration::from_secs(2);

        let observed_a = register_peer(
            &peer_a_socket,
            server_addr,
            "peer-a",
            peer_a_lan,
            token_a,
            timeout,
        )
        .await
        .expect("peer A registers");
        assert_eq!(observed_a, peer_a_public);

        let observed_b = register_peer(
            &peer_b_socket,
            server_addr,
            "peer-b",
            peer_b_lan,
            token_b,
            timeout,
        )
        .await
        .expect("peer B registers");
        assert_eq!(observed_b, peer_b_public);

        let (found_public, found_local) = lookup_peer(
            &peer_a_socket,
            server_addr,
            "peer-a",
            token_a,
            "peer-b",
            timeout,
        )
        .await
        .expect("peer A finds peer B");
        assert_eq!(found_public, peer_b_public);
        assert_eq!(found_local, peer_b_lan);

        let punch_notify = recv_punch_notify(&peer_b_socket, server_addr, timeout)
            .await
            .expect("peer B receives PunchNotify");
        assert_eq!(
            punch_notify,
            PunchNotification {
                from_peer_id: "peer-a".to_owned(),
                from_public_addr: peer_a_public,
                from_local_addr: peer_a_lan,
            }
        );

        send_udp_punch_burst(&peer_a_socket, found_public, 2)
            .await
            .expect("peer A sends UDP punch burst");

        let mut punch_buf = [0u8; 64];
        for _ in 0..2 {
            let (len, from) = tokio::time::timeout(timeout, peer_b_socket.recv_from(&mut punch_buf))
                .await
                .expect("punch datagram arrives in time")
                .expect("peer B receives punch datagram");
            assert_eq!(from, peer_a_public);
            assert_eq!(&punch_buf[..len], PUNCH_DATAGRAM_MAGIC);
        }

        shutdown_tx.send(true).expect("shutdown signal sends");
        server_task
            .await
            .expect("server task joins")
            .expect("server exits cleanly");
    }

    #[tokio::test]
    async fn lookup_missing_peer_returns_peer_not_found() {
        let server = SignalingServer::bind(loopback_ephemeral(), SignalingServerConfig::default())
            .await
            .expect("signaling server binds");
        let server_addr = server.local_addr();

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let server_task = tokio::spawn(server.run(shutdown_rx));

        let client = UdpSocket::bind(loopback_ephemeral())
            .await
            .expect("client socket binds");
        let token_a = generate_auth_token().expect("token A");
        let lan = SocketAddr::from((Ipv4Addr::new(192, 168, 1, 10), 47984));

        register_peer(
            &client,
            server_addr,
            "peer-a",
            lan,
            token_a,
            Duration::from_secs(2),
        )
        .await
        .expect("peer-a registers");

        let err = lookup_peer(
            &client,
            server_addr,
            "peer-a",
            token_a,
            "ghost-peer",
            Duration::from_secs(2),
        )
        .await
        .expect_err("unknown peer must fail lookup");
        assert!(matches!(err, SignalingError::PeerNotFound(id) if id == "ghost-peer"));

        shutdown_tx.send(true).expect("shutdown signal sends");
        server_task
            .await
            .expect("server task joins")
            .expect("server exits cleanly");
    }

    #[tokio::test]
    async fn enforces_max_peers_and_evicts_expired_entries() {
        let config = SignalingServerConfig {
            max_peers: 1,
            peer_ttl: Duration::from_millis(80),
            ..SignalingServerConfig::default()
        };
        let server = SignalingServer::bind(loopback_ephemeral(), config)
            .await
            .expect("signaling server binds");
        let server_addr = server.local_addr();

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let server_task = tokio::spawn(server.run(shutdown_rx));

        let peer_a = UdpSocket::bind(loopback_ephemeral())
            .await
            .expect("peer A binds");
        let peer_b = UdpSocket::bind(loopback_ephemeral())
            .await
            .expect("peer B binds");
        let lan = SocketAddr::from((Ipv4Addr::new(192, 168, 1, 50), 47984));
        let token_a = generate_auth_token().expect("token A");
        let token_b = generate_auth_token().expect("token B");
        let timeout = Duration::from_secs(1);

        register_peer(&peer_a, server_addr, "peer-a", lan, token_a, timeout)
            .await
            .expect("first peer registers");

        let full_err = register_peer(&peer_b, server_addr, "peer-b", lan, token_b, timeout)
            .await
            .expect_err("second peer rejected while table full");
        assert!(matches!(full_err, SignalingError::ServerError(_)));

        // Existing peer refresh with matching token succeeds even at capacity.
        register_peer(&peer_a, server_addr, "peer-a", lan, token_a, timeout)
            .await
            .expect("existing peer refreshes at capacity");

        tokio::time::sleep(Duration::from_millis(130)).await;

        // After peer-a expires, peer-b can register and see that peer-a is gone.
        register_peer(&peer_b, server_addr, "peer-b", lan, token_b, timeout)
            .await
            .expect("new peer registers after eviction");

        let expired_err = lookup_peer(&peer_b, server_addr, "peer-b", token_b, "peer-a", timeout)
            .await
            .expect_err("expired peer is evicted");
        assert!(matches!(expired_err, SignalingError::PeerNotFound(id) if id == "peer-a"));

        shutdown_tx.send(true).expect("shutdown signal sends");
        server_task
            .await
            .expect("server task joins")
            .expect("server exits cleanly");
    }

    #[tokio::test]
    async fn rejects_peer_hijacking_with_wrong_auth_token() {
        let server = SignalingServer::bind(loopback_ephemeral(), SignalingServerConfig::default())
            .await
            .expect("signaling server binds");
        let server_addr = server.local_addr();

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let server_task = tokio::spawn(server.run(shutdown_rx));

        let victim = UdpSocket::bind(loopback_ephemeral())
            .await
            .expect("victim binds");
        let attacker = UdpSocket::bind(loopback_ephemeral())
            .await
            .expect("attacker binds");
        let observer = UdpSocket::bind(loopback_ephemeral())
            .await
            .expect("observer binds");

        let victim_public = victim.local_addr().expect("victim addr");
        let victim_lan = SocketAddr::from((Ipv4Addr::new(192, 168, 1, 10), 47984));
        let attacker_lan = SocketAddr::from((Ipv4Addr::new(10, 10, 10, 66), 47984));
        let victim_token = generate_auth_token().expect("victim token");
        let attacker_token = generate_auth_token().expect("attacker token");
        let observer_token = generate_auth_token().expect("observer token");

        register_peer(
            &victim,
            server_addr,
            "victim-pc",
            victim_lan,
            victim_token,
            Duration::from_secs(2),
        )
        .await
        .expect("victim registers");

        // Attacker attempts to overwrite victim-pc with a different token -> silently dropped.
        let hijack_err = register_peer(
            &attacker,
            server_addr,
            "victim-pc",
            attacker_lan,
            attacker_token,
            Duration::from_millis(120),
        )
        .await
        .expect_err("hijack attempt must be rejected");
        assert!(matches!(hijack_err, SignalingError::Timeout(_)));

        // Legitimate lookup still resolves to victim's original endpoints.
        register_peer(
            &observer,
            server_addr,
            "observer",
            victim_lan,
            observer_token,
            Duration::from_secs(2),
        )
        .await
        .expect("observer registers");
        let (found_pub, found_lan) = lookup_peer(
            &observer,
            server_addr,
            "observer",
            observer_token,
            "victim-pc",
            Duration::from_secs(2),
        )
        .await
        .expect("observer looks up victim");
        assert_eq!(found_pub, victim_public);
        assert_eq!(found_lan, victim_lan);

        shutdown_tx.send(true).expect("shutdown signal sends");
        server_task
            .await
            .expect("server task joins")
            .expect("server exits cleanly");
    }

    #[tokio::test]
    async fn drops_unauthenticated_and_spoofed_lookups_silently() {
        let server = SignalingServer::bind(loopback_ephemeral(), SignalingServerConfig::default())
            .await
            .expect("signaling server binds");
        let server_addr = server.local_addr();

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let server_task = tokio::spawn(server.run(shutdown_rx));

        let target = UdpSocket::bind(loopback_ephemeral())
            .await
            .expect("target binds");
        let legit = UdpSocket::bind(loopback_ephemeral())
            .await
            .expect("legit binds");
        let spoofer = UdpSocket::bind(loopback_ephemeral())
            .await
            .expect("spoofer binds");

        let lan = SocketAddr::from((Ipv4Addr::new(192, 168, 1, 33), 47984));
        let target_token = generate_auth_token().expect("target token");
        let legit_token = generate_auth_token().expect("legit token");
        let wrong_token = generate_auth_token().expect("wrong token");

        register_peer(
            &target,
            server_addr,
            "target-pc",
            lan,
            target_token,
            Duration::from_secs(2),
        )
        .await
        .expect("target registers");
        register_peer(
            &legit,
            server_addr,
            "legit-client",
            lan,
            legit_token,
            Duration::from_secs(2),
        )
        .await
        .expect("legit registers");

        let short = Duration::from_millis(120);

        // 1. Unregistered requester -> dropped silently.
        let unreg = lookup_peer(&spoofer, server_addr, "ghost", wrong_token, "target-pc", short)
            .await
            .expect_err("unregistered lookup dropped");
        assert!(matches!(unreg, SignalingError::Timeout(_)));

        // 2. Registered requester with wrong token -> dropped silently.
        let bad_tok = lookup_peer(
            &legit,
            server_addr,
            "legit-client",
            wrong_token,
            "target-pc",
            short,
        )
        .await
        .expect_err("wrong token lookup dropped");
        assert!(matches!(bad_tok, SignalingError::Timeout(_)));

        // 3. Different socket (different source port) using legit's ID and token -> dropped silently.
        let spoof_src = lookup_peer(
            &spoofer,
            server_addr,
            "legit-client",
            legit_token,
            "target-pc",
            short,
        )
        .await
        .expect_err("source-mismatched lookup dropped");
        assert!(matches!(spoof_src, SignalingError::Timeout(_)));

        // Target must have received ZERO spoofed PunchNotify packets.
        let no_notify = recv_punch_notify(&target, server_addr, short).await;
        assert!(matches!(no_notify, Err(SignalingError::Timeout(_))));

        shutdown_tx.send(true).expect("shutdown signal sends");
        server_task
            .await
            .expect("server task joins")
            .expect("server exits cleanly");
    }

    #[tokio::test]
    async fn enforces_per_ip_quota_and_rate_limit() {
        let config = SignalingServerConfig {
            max_peers: 100,
            peer_ttl: Duration::from_secs(60),
            max_peers_per_ip: 2,
            max_packets_per_sec_per_ip: 4,
        };
        let server = SignalingServer::bind(loopback_ephemeral(), config)
            .await
            .expect("signaling server binds");
        let server_addr = server.local_addr();

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let server_task = tokio::spawn(server.run(shutdown_rx));

        let sock = UdpSocket::bind(loopback_ephemeral())
            .await
            .expect("socket binds");
        let lan = SocketAddr::from((Ipv4Addr::new(192, 168, 1, 77), 47984));
        let tok1 = generate_auth_token().expect("tok1");
        let tok2 = generate_auth_token().expect("tok2");
        let tok3 = generate_auth_token().expect("tok3");

        // Packets 1 and 2 succeed (up to per-IP peer quota of 2).
        register_peer(&sock, server_addr, "p1", lan, tok1, Duration::from_secs(2))
            .await
            .expect("p1 registers");
        register_peer(&sock, server_addr, "p2", lan, tok2, Duration::from_secs(2))
            .await
            .expect("p2 registers");

        // Packet 3 hits per-IP peer quota -> ServerError.
        let quota_err = register_peer(&sock, server_addr, "p3", lan, tok3, Duration::from_secs(2))
            .await
            .expect_err("p3 exceeds per-IP quota");
        assert!(matches!(quota_err, SignalingError::ServerError(_)));

        // Packet 4 refreshes p1 (consumes 4th packet in 1s window).
        register_peer(&sock, server_addr, "p1", lan, tok1, Duration::from_secs(2))
            .await
            .expect("p1 refresh succeeds within rate limit");

        // Packet 5 exceeds max_packets_per_sec_per_ip (4) -> silently dropped (Timeout).
        let rate_err = register_peer(
            &sock,
            server_addr,
            "p1",
            lan,
            tok1,
            Duration::from_millis(120),
        )
        .await
        .expect_err("5th packet in same second rate-limited");
        assert!(matches!(rate_err, SignalingError::Timeout(_)));

        shutdown_tx.send(true).expect("shutdown signal sends");
        server_task
            .await
            .expect("server task joins")
            .expect("server exits cleanly");
    }

    #[tokio::test]
    async fn ignores_malformed_and_oversized_datagrams() {
        let server = SignalingServer::bind(loopback_ephemeral(), SignalingServerConfig::default())
            .await
            .expect("signaling server binds");
        let server_addr = server.local_addr();

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let server_task = tokio::spawn(server.run(shutdown_rx));

        let sock = UdpSocket::bind(loopback_ephemeral())
            .await
            .expect("socket binds");

        sock.send_to(b"not-a-valid-signal-packet", server_addr)
            .await
            .expect("garbage sends");
        let oversized = vec![0xFFu8; MAX_SIGNAL_PACKET_BYTES + 32];
        sock.send_to(&oversized, server_addr)
            .await
            .expect("oversized datagram sends");

        let token = generate_auth_token().expect("token");
        let observed = register_peer(
            &sock,
            server_addr,
            "survivor",
            SocketAddr::from((Ipv4Addr::LOCALHOST, 47984)),
            token,
            Duration::from_secs(2),
        )
        .await
        .expect("server continues serving valid peers after bad packets");
        assert_eq!(observed, sock.local_addr().expect("socket local_addr"));

        shutdown_tx.send(true).expect("shutdown signal sends");
        server_task
            .await
            .expect("server task joins")
            .expect("server exits cleanly");
    }

    #[tokio::test]
    async fn check_presence_authenticates_rejects_bad_token_and_enforces_32_limit() {
        let server = SignalingServer::bind(loopback_ephemeral(), SignalingServerConfig::default())
            .await
            .expect("signaling server binds");
        let server_addr = server.local_addr();

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let server_task = tokio::spawn(server.run(shutdown_rx));

        let peer_a = UdpSocket::bind(loopback_ephemeral())
            .await
            .expect("peer A binds");
        let peer_b = UdpSocket::bind(loopback_ephemeral())
            .await
            .expect("peer B binds");
        let peer_b_public = peer_b.local_addr().expect("peer B addr");
        let lan = SocketAddr::from((Ipv4Addr::new(192, 168, 1, 88), 47984));
        let token_a = generate_auth_token().expect("token A");
        let token_b = generate_auth_token().expect("token B");
        let wrong_token = generate_auth_token().expect("wrong token");
        let timeout = Duration::from_secs(2);

        register_peer(&peer_a, server_addr, "VLX-1111-2222", lan, token_a, timeout)
            .await
            .expect("peer A registers");
        register_peer(&peer_b, server_addr, "VLX-AAAA-BBBB", lan, token_b, timeout)
            .await
            .expect("peer B registers");

        // 1. Authenticated CheckPresence returns only online peer IDs with masked 0.0.0.0:0 addr.
        let query = vec!["VLX-AAAA-BBBB".to_owned(), "VLX-OFFLINE-01".to_owned()];
        let online = check_presence(server_addr, "VLX-1111-2222", token_a, &query, timeout)
            .await
            .expect("authenticated check_presence succeeds");
        assert_eq!(
            online,
            vec![(
                "VLX-AAAA-BBBB".to_owned(),
                SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
            )]
        );

        // 2. Wrong token is silently dropped (Timeout -> anti-enumeration / anti-reflection).
        let unauth = check_presence(
            server_addr,
            "VLX-1111-2222",
            wrong_token,
            &query,
            Duration::from_millis(120),
        )
        .await
        .expect_err("wrong token must be rejected");
        assert!(matches!(unauth, SignalingError::Timeout(_)));

        // 3. More than 32 peers is rejected immediately.
        let too_many: Vec<String> = (0..=MAX_PRESENCE_QUERY_PEERS)
            .map(|i| format!("VLX-{i:04}-0000"))
            .collect();
        let over_err = check_presence(server_addr, "VLX-1111-2222", token_a, &too_many, timeout)
            .await
            .expect_err(">32 peers must be rejected");
        assert!(matches!(over_err, SignalingError::InvalidField(_)));

        // 4. punch_and_lookup_on_socket returns public + local and punches on the same socket.
        let candidates = punch_and_lookup_on_socket(
            &peer_a,
            server_addr,
            "VLX-1111-2222",
            token_a,
            "VLX-AAAA-BBBB",
            timeout,
        )
        .await
        .expect("punch_and_lookup_on_socket succeeds");
        assert_eq!(candidates.first().copied(), Some(peer_b_public));
        assert!(candidates.contains(&lan));

        let notify = recv_punch_notify(&peer_b, server_addr, timeout)
            .await
            .expect("peer B gets PunchNotify");
        assert_eq!(notify.from_peer_id, "VLX-1111-2222");

        shutdown_tx.send(true).expect("shutdown signal sends");
        server_task
            .await
            .expect("server task joins")
            .expect("server exits cleanly");
    }
}
