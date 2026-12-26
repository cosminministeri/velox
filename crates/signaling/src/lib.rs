pub mod client;
pub mod protocol;
pub mod server;

pub use client::{
    check_presence, check_presence_on_socket, encode_relay_datagram, lookup_peer,
    punch_and_lookup_on_socket, recv_punch_notify, register_peer, send_relay_keepalive,
    send_udp_punch_burst, PunchNotification, PUNCH_BURST_INTERVAL,
};
pub use protocol::{
    decode_signal, encode_signal, generate_auth_token, parse_relay_header, validate_peer_id,
    SignalMessage, SignalingError, DEFAULT_RELAY_PORT, DEFAULT_SIGNALING_PORT,
    MAX_ERROR_MESSAGE_LEN, MAX_PEER_ID_LEN, MAX_PRESENCE_QUERY_PEERS, MAX_RELAY_PACKET_BYTES,
    MAX_SIGNAL_PACKET_BYTES, PUNCH_DATAGRAM_MAGIC, RELAY_HEADER_LEN, RELAY_MAGIC, RELAY_TOKEN_LEN,
    SIGNAL_AUTH_TOKEN_LEN,
};
pub use server::{
    RelayServerConfig, SignalingServer, SignalingServerConfig, VeloxSignalingRelay,
    DEFAULT_MAX_PACKETS_PER_SEC_PER_IP, DEFAULT_MAX_PEERS, DEFAULT_MAX_PEERS_PER_IP,
    DEFAULT_MAX_RELAY_SESSIONS, DEFAULT_PEER_TTL, DEFAULT_RELAY_MAX_NEW_SESSIONS_PER_MIN_PER_IP,
    DEFAULT_RELAY_MAX_PACKETS_PER_SEC_PER_IP, DEFAULT_RELAY_PEER_IDLE_TTL, DEFAULT_RELAY_TTL,
    MAX_RATE_LIMIT_ENTRIES,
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

    #[tokio::test]
    async fn relay_forwards_opaque_bytes_enforces_cap_ttl_and_blocks_hijack() {
        let cfg = RelayServerConfig {
            max_sessions: 1,
            session_ttl: Duration::from_millis(250),
            peer_idle_ttl: Duration::from_millis(200),
            max_packets_per_sec_per_ip: 1000,
            max_new_sessions_per_min_per_ip: 100,
        };
        let relay = VeloxSignalingRelay::bind(loopback_ephemeral(), cfg)
            .await
            .expect("relay binds");
        let relay_addr = relay.local_addr();
        let (sd_tx, sd_rx) = watch::channel(false);
        let relay_task = tokio::spawn(relay.run(sd_rx));

        let peer_a = UdpSocket::bind(loopback_ephemeral()).await.expect("a");
        let peer_b = UdpSocket::bind(loopback_ephemeral()).await.expect("b");
        let attacker = UdpSocket::bind(loopback_ephemeral()).await.expect("c");

        let token1 = generate_auth_token().expect("token1");
        let token2 = generate_auth_token().expect("token2");

        // Peer A registers via keepalive (0-byte payload, zero amplification).
        send_relay_keepalive(&peer_a, relay_addr, token1)
            .await
            .expect("keepalive A");
        tokio::time::sleep(Duration::from_millis(15)).await;

        // Peer B sends opaque bytes -> forwarded zero-copy to Peer A.
        let pkt_b_to_a = encode_relay_datagram(token1, b"hello-encrypted-a").expect("pkt B->A");
        peer_b
            .send_to(&pkt_b_to_a, relay_addr)
            .await
            .expect("send B->A");

        let mut buf = [0u8; MAX_RELAY_PACKET_BYTES];
        let (len, from) =
            tokio::time::timeout(Duration::from_secs(2), peer_a.recv_from(&mut buf))
                .await
                .expect("A recv timeout")
                .expect("A recv");
        assert_eq!(from, relay_addr);
        assert_eq!(&buf[..len], pkt_b_to_a.as_slice());

        // Peer A replies -> forwarded to Peer B.
        let pkt_a_to_b = encode_relay_datagram(token1, b"hello-encrypted-b").expect("pkt A->B");
        peer_a
            .send_to(&pkt_a_to_b, relay_addr)
            .await
            .expect("send A->B");
        let (len_b, from_b) =
            tokio::time::timeout(Duration::from_secs(2), peer_b.recv_from(&mut buf))
                .await
                .expect("B recv timeout")
                .expect("B recv");
        assert_eq!(from_b, relay_addr);
        assert_eq!(&buf[..len_b], pkt_a_to_b.as_slice());

        // 3rd endpoint (attacker) attempting to inject into paired token1 MUST be silently dropped!
        let spoof = encode_relay_datagram(token1, b"hijack").expect("spoof");
        attacker.send_to(&spoof, relay_addr).await.expect("send spoof");
        assert!(
            tokio::time::timeout(Duration::from_millis(50), peer_a.recv_from(&mut buf))
                .await
                .is_err()
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(50), peer_b.recv_from(&mut buf))
                .await
                .is_err()
        );

        // Refresh token1 so it is guaranteed active, then verify session cap=1 drops token2.
        send_relay_keepalive(&peer_a, relay_addr, token1)
            .await
            .expect("refresh token1");
        tokio::time::sleep(Duration::from_millis(10)).await;
        let cap_pkt = encode_relay_datagram(token2, b"over-cap").expect("cap pkt");
        attacker
            .send_to(&cap_pkt, relay_addr)
            .await
            .expect("send over cap");
        peer_b
            .send_to(&cap_pkt, relay_addr)
            .await
            .expect("peer_b tries token2");
        assert!(
            tokio::time::timeout(Duration::from_millis(50), attacker.recv_from(&mut buf))
                .await
                .is_err()
        );

        // After TTL expiry (250ms), token1 expires and token2 succeeds cleanly!
        tokio::time::sleep(Duration::from_millis(280)).await;
        send_relay_keepalive(&attacker, relay_addr, token2)
            .await
            .expect("keepalive token2");
        tokio::time::sleep(Duration::from_millis(15)).await;
        peer_b
            .send_to(&cap_pkt, relay_addr)
            .await
            .expect("peer_b sends token2 after eviction");
        let (len2, _) =
            tokio::time::timeout(Duration::from_secs(2), attacker.recv_from(&mut buf))
                .await
                .expect("token2 recv after eviction")
                .expect("recv");
        assert_eq!(&buf[..len2], cap_pkt.as_slice());

        let _ = sd_tx.send(true);
        relay_task.await.expect("join").expect("clean exit");
    }

    #[tokio::test]
    async fn real_quic_hello_welcome_and_media_through_velox_signaling_relay() {
        use velox_core::abr::QualityProfile;
        use velox_core::protocol::{
            ChromaMode, CodecId, ControlMessage, DeviceCapabilities, GamepadState, PlatformKind,
        };
        use velox_core::security::HostIdentity;
        use velox_core::transport::{
            generate_relay_session_token, ClientEvent, HostEvent, HostSessionConfig,
            QuicClientSession, QuicHostServer,
        };
        use velox_core::PROTOCOL_VERSION;

        let relay =
            VeloxSignalingRelay::bind(loopback_ephemeral(), RelayServerConfig::default())
                .await
                .expect("bind VeloxSignalingRelay");
        let relay_addr = relay.local_addr();
        let (relay_sd_tx, relay_sd_rx) = watch::channel(false);
        let relay_task = tokio::spawn(relay.run(relay_sd_rx));

        let token = generate_relay_session_token().expect("relay token");
        let identity = HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
        let valid_fp = identity.cert_sha256.clone();

        let (server, mut host_events) = QuicHostServer::bind(
            loopback_ephemeral(),
            identity,
            HostSessionConfig {
                host_platform: PlatformKind::Windows,
                capabilities: DeviceCapabilities {
                    supports_touch: false,
                    supports_mouse_keyboard: true,
                    supports_clipboard: true,
                },
                default_codec: CodecId::Av1,
                width: 2560,
                height: 1440,
                fps: 120,
                require_pairing_code: true,
            },
        )
        .expect("host bind");

        server.set_host_av1_encode_supported(true);
        server
            .enable_udp_relay(relay_addr, token)
            .await
            .expect("host enables UDP relay");
        let pin = server.pairing_code().to_owned();

        let hello = ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Android,
            client_name: "Android-Relayed".to_owned(),
            preferred_codec: CodecId::Av1,
            max_width: 2560,
            max_height: 1440,
            max_fps: 120,
            pairing_code: Some(pin),
        };

        let (client, mut client_events) = QuicClientSession::connect_via_udp_relay(
            relay_addr,
            token,
            Some(&valid_fp),
            hello,
            QualityProfile::Ultra120,
        )
        .await
        .expect("real QUIC TLS 1.3 handshake via VeloxSignalingRelay must succeed");

        assert_eq!(client.welcome().host_platform, PlatformKind::Windows);
        assert_eq!(client.welcome().selected_codec, CodecId::Av1);
        assert_eq!(client.welcome().fps, 120);

        let connected = tokio::time::timeout(Duration::from_secs(2), host_events.recv())
            .await
            .expect("host connected")
            .expect("event");
        assert!(matches!(
            connected,
            HostEvent::ClientConnected(ref p) if p.client_name == "Android-Relayed"
        ));

        // Verify real bidirectional encrypted traffic (AV1 video + Gamepad + Mic + Chroma) through relay!
        let frame_bytes: Vec<u8> = (0..4096usize).map(|i| (i % 239) as u8).collect();
        server
            .send_video_frame(1, 8_333, CodecId::Av1, true, &frame_bytes)
            .await
            .expect("send video through relay");

        let got_frame = tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(ev) = client_events.recv().await {
                if let ClientEvent::VideoFrame(f) = ev {
                    if f.codec == CodecId::Av1 && f.payload == frame_bytes {
                        return true;
                    }
                }
            }
            false
        })
        .await
        .expect("video via relay timeout");
        assert!(got_frame);

        let gp = GamepadState {
            controller_idx: 0,
            buttons: 0x0010,
            left_trigger: 128,
            right_trigger: 255,
            thumb_lx: 10_000,
            thumb_ly: -10_000,
            thumb_rx: 0,
            thumb_ry: 0,
        };
        client.set_chroma_mode(ChromaMode::Sharp444).await.expect("chroma");
        client.send_gamepad_state(gp).expect("gamepad");
        client.send_mic_audio(9, &[0x11, 0x22, 0x33]).expect("mic");

        let mut got_chroma = false;
        let mut got_gp = false;
        let mut got_mic = false;
        tokio::time::timeout(Duration::from_secs(3), async {
            while !(got_chroma && got_gp && got_mic) {
                match host_events.recv().await {
                    Some(HostEvent::ChromaModeChanged {
                        mode: ChromaMode::Sharp444,
                    }) => got_chroma = true,
                    Some(HostEvent::GamepadState(s)) if s == gp => got_gp = true,
                    Some(HostEvent::MicAudioPacket { seq: 9, opus_data })
                        if opus_data == vec![0x11, 0x22, 0x33] =>
                    {
                        got_mic = true;
                    }
                    Some(_) => {}
                    None => break,
                }
            }
        })
        .await
        .expect("host events through relay");
        assert!(got_chroma && got_gp && got_mic);

        client.disconnect("test complete");
        server.shutdown().await;
        let _ = relay_sd_tx.send(true);
        relay_task.await.expect("relay join").expect("relay clean exit");
    }

    #[tokio::test]
    async fn relay_replaces_idle_peer_slot_while_other_peer_keeps_alive() {
        let cfg = RelayServerConfig {
            max_sessions: 8,
            session_ttl: Duration::from_secs(5),
            peer_idle_ttl: Duration::from_millis(120),
            max_packets_per_sec_per_ip: 1000,
            max_new_sessions_per_min_per_ip: 100,
        };
        let relay = VeloxSignalingRelay::bind(loopback_ephemeral(), cfg)
            .await
            .expect("relay binds");
        let relay_addr = relay.local_addr();
        let (sd_tx, sd_rx) = watch::channel(false);
        let relay_task = tokio::spawn(relay.run(sd_rx));

        let peer_a = UdpSocket::bind(loopback_ephemeral()).await.expect("a");
        let peer_b = UdpSocket::bind(loopback_ephemeral()).await.expect("b");
        let peer_c = UdpSocket::bind(loopback_ephemeral()).await.expect("c");
        let peer_d = UdpSocket::bind(loopback_ephemeral()).await.expect("d");
        let token = generate_auth_token().expect("token");
        let mut buf = [0u8; MAX_RELAY_PACKET_BYTES];

        // 1. Pair peer_a and peer_b cleanly.
        send_relay_keepalive(&peer_a, relay_addr, token)
            .await
            .expect("ka A");
        tokio::time::sleep(Duration::from_millis(15)).await;
        let pkt_b = encode_relay_datagram(token, b"from-b").expect("pkt b");
        peer_b.send_to(&pkt_b, relay_addr).await.expect("send b");
        let (len, _) = tokio::time::timeout(Duration::from_secs(1), peer_a.recv_from(&mut buf))
            .await
            .expect("a recv")
            .expect("ok");
        assert_eq!(&buf[..len], pkt_b.as_slice());

        // While both peer_a and peer_b are active (< 120ms), peer_c is rejected (anti-hijack).
        let hijack = encode_relay_datagram(token, b"early-c").expect("early c");
        peer_c.send_to(&hijack, relay_addr).await.expect("send early c");
        assert!(
            tokio::time::timeout(Duration::from_millis(40), peer_a.recv_from(&mut buf))
                .await
                .is_err()
        );

        // 2. peer_a sends continuous keepalives while peer_b goes silent past peer_idle_ttl (120ms).
        //    session_ttl (5s) is NOT expired, proving peer_a keepalives do NOT renew peer_b_last_seen.
        for _ in 0..6 {
            tokio::time::sleep(Duration::from_millis(30)).await;
            send_relay_keepalive(&peer_a, relay_addr, token)
                .await
                .expect("ka A");
        }

        // 3. peer_c (new ephemeral port) reconnects and replaces expired peer_b!
        let pkt_c_to_a = encode_relay_datagram(token, b"reconnect-c-to-a").expect("c->a");
        peer_c.send_to(&pkt_c_to_a, relay_addr).await.expect("send c->a");
        let (len_a, _) = tokio::time::timeout(Duration::from_secs(1), peer_a.recv_from(&mut buf))
            .await
            .expect("a receives c")
            .expect("ok");
        assert_eq!(&buf[..len_a], pkt_c_to_a.as_slice());

        // peer_a replies -> reaches peer_c (not dead peer_b).
        let pkt_a_to_c = encode_relay_datagram(token, b"reply-a-to-c").expect("a->c");
        peer_a.send_to(&pkt_a_to_c, relay_addr).await.expect("send a->c");
        let (len_c, _) = tokio::time::timeout(Duration::from_secs(1), peer_c.recv_from(&mut buf))
            .await
            .expect("c receives reply from a")
            .expect("ok");
        assert_eq!(&buf[..len_c], pkt_a_to_c.as_slice());
        assert!(
            tokio::time::timeout(Duration::from_millis(40), peer_b.recv_from(&mut buf))
                .await
                .is_err()
        );

        // 4. Symmetric check: peer_c keeps sending keepalives while peer_a goes silent past peer_idle_ttl.
        //    peer_d must replace expired peer_a and exchange packets with peer_c!
        for _ in 0..6 {
            tokio::time::sleep(Duration::from_millis(30)).await;
            send_relay_keepalive(&peer_c, relay_addr, token)
                .await
                .expect("ka C");
        }
        let pkt_d_to_c = encode_relay_datagram(token, b"reconnect-d-to-c").expect("d->c");
        peer_d.send_to(&pkt_d_to_c, relay_addr).await.expect("send d->c");
        let (len_c2, _) = tokio::time::timeout(Duration::from_secs(1), peer_c.recv_from(&mut buf))
            .await
            .expect("c receives d")
            .expect("ok");
        assert_eq!(&buf[..len_c2], pkt_d_to_c.as_slice());

        let pkt_c_to_d = encode_relay_datagram(token, b"reply-c-to-d").expect("c->d");
        peer_c.send_to(&pkt_c_to_d, relay_addr).await.expect("send c->d");
        let (len_d, _) = tokio::time::timeout(Duration::from_secs(1), peer_d.recv_from(&mut buf))
            .await
            .expect("d receives reply from c")
            .expect("ok");
        assert_eq!(&buf[..len_d], pkt_c_to_d.as_slice());

        let _ = sd_tx.send(true);
        relay_task.await.expect("join").expect("clean exit");
    }
}
