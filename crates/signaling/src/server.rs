use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use subtle::ConstantTimeEq as _;
use tokio::net::UdpSocket;
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;
use tracing::{debug, trace, warn};

use crate::protocol::{
    is_transient_udp_recv_error, SignalMessage, SignalingError, MAX_PRESENCE_QUERY_PEERS,
    MAX_SIGNAL_PACKET_BYTES, SIGNAL_AUTH_TOKEN_LEN,
};

pub const DEFAULT_MAX_PEERS: usize = 4096;
pub const DEFAULT_MAX_PEERS_PER_IP: usize = 8;
pub const DEFAULT_MAX_PACKETS_PER_SEC_PER_IP: u32 = 30;
pub const MAX_RATE_LIMIT_ENTRIES: usize = 8192;
pub const DEFAULT_PEER_TTL: Duration = Duration::from_secs(60);

const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(1);
const MIN_EVICT_INTERVAL: Duration = Duration::from_millis(50);
const MAX_EVICT_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignalingServerConfig {
    pub max_peers: usize,
    pub peer_ttl: Duration,
    pub max_peers_per_ip: usize,
    pub max_packets_per_sec_per_ip: u32,
}

impl Default for SignalingServerConfig {
    fn default() -> Self {
        Self {
            max_peers: DEFAULT_MAX_PEERS,
            peer_ttl: DEFAULT_PEER_TTL,
            max_peers_per_ip: DEFAULT_MAX_PEERS_PER_IP,
            max_packets_per_sec_per_ip: DEFAULT_MAX_PACKETS_PER_SEC_PER_IP,
        }
    }
}

impl SignalingServerConfig {
    pub fn validate(&self) -> Result<(), SignalingError> {
        if self.max_peers == 0 {
            return Err(SignalingError::InvalidConfig(
                "max_peers must be greater than zero",
            ));
        }
        if self.peer_ttl.is_zero() {
            return Err(SignalingError::InvalidConfig(
                "peer_ttl must be greater than zero",
            ));
        }
        if self.max_peers_per_ip == 0 {
            return Err(SignalingError::InvalidConfig(
                "max_peers_per_ip must be greater than zero",
            ));
        }
        if self.max_packets_per_sec_per_ip == 0 {
            return Err(SignalingError::InvalidConfig(
                "max_packets_per_sec_per_ip must be greater than zero",
            ));
        }
        Ok(())
    }

    fn advertised_ttl_secs(&self) -> u16 {
        u16::try_from(self.peer_ttl.as_secs())
            .unwrap_or(u16::MAX)
            .max(1)
    }

    fn evict_interval(&self) -> Duration {
        (self.peer_ttl / 2).clamp(MIN_EVICT_INTERVAL, MAX_EVICT_INTERVAL)
    }
}

#[derive(Debug, Clone)]
struct PeerEntry {
    public_addr: SocketAddr,
    local_addr: SocketAddr,
    auth_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
    last_seen: Instant,
}

#[derive(Debug, Clone, Copy)]
struct IpRateWindow {
    window_start: Instant,
    packet_count: u32,
}

#[derive(Debug)]
pub struct SignalingServer {
    socket: UdpSocket,
    local_addr: SocketAddr,
    config: SignalingServerConfig,
    peers: HashMap<String, PeerEntry>,
    ip_rates: HashMap<IpAddr, IpRateWindow>,
}

impl SignalingServer {
    pub async fn bind(
        addr: SocketAddr,
        config: SignalingServerConfig,
    ) -> Result<Self, SignalingError> {
        config.validate()?;
        let socket = UdpSocket::bind(addr).await?;
        let local_addr = socket.local_addr()?;
        Ok(Self {
            socket,
            local_addr,
            config,
            peers: HashMap::new(),
            ip_rates: HashMap::new(),
        })
    }

    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub const fn config(&self) -> SignalingServerConfig {
        self.config
    }

    pub async fn run(
        mut self,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<(), SignalingError> {
        if *shutdown.borrow() {
            return Ok(());
        }

        let mut buf = [0u8; MAX_SIGNAL_PACKET_BYTES + 1];
        let mut evict_tick = tokio::time::interval(self.config.evict_interval());
        evict_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        evict_tick.tick().await;

        loop {
            tokio::select! {
                changed = shutdown.changed() => {
                    match changed {
                        Ok(()) if *shutdown.borrow() => {
                            debug!(local_addr = %self.local_addr, "signaling server shutting down");
                            break;
                        }
                        Ok(()) => {}
                        Err(_) => {
                            debug!(local_addr = %self.local_addr, "shutdown channel closed; stopping signaling server");
                            break;
                        }
                    }
                }
                _ = evict_tick.tick() => {
                    let now = Instant::now();
                    let evicted = self.evict_expired(now);
                    self.evict_stale_rate_limits(now);
                    if evicted > 0 {
                        debug!(
                            evicted,
                            active_peers = self.peers.len(),
                            "evicted expired signaling peers"
                        );
                    }
                }
                recv_res = self.socket.recv_from(&mut buf) => {
                    match recv_res {
                        Ok((len, src)) => {
                            self.handle_datagram(&buf[..len], src).await;
                        }
                        Err(err) if is_transient_udp_recv_error(&err) => {
                            trace!(error = %err, "ignoring transient UDP recv error");
                        }
                        Err(err) => {
                            warn!(error = %err, "UDP recv error in signaling server");
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    }
                }
            }
        }

        Ok(())
    }

    fn evict_expired(&mut self, now: Instant) -> usize {
        let ttl = self.config.peer_ttl;
        let before = self.peers.len();
        self.peers
            .retain(|_, entry| now.saturating_duration_since(entry.last_seen) < ttl);
        before.saturating_sub(self.peers.len())
    }

    fn evict_stale_rate_limits(&mut self, now: Instant) {
        self.ip_rates.retain(|_, window| {
            now.saturating_duration_since(window.window_start) < RATE_LIMIT_WINDOW
        });
    }

    fn check_rate_limit(&mut self, ip: IpAddr, now: Instant) -> bool {
        if let Some(window) = self.ip_rates.get_mut(&ip) {
            if now.saturating_duration_since(window.window_start) >= RATE_LIMIT_WINDOW {
                window.window_start = now;
                window.packet_count = 1;
                return true;
            }
            if window.packet_count >= self.config.max_packets_per_sec_per_ip {
                return false;
            }
            window.packet_count = window.packet_count.saturating_add(1);
            return true;
        }

        if self.ip_rates.len() >= MAX_RATE_LIMIT_ENTRIES {
            self.evict_stale_rate_limits(now);
            if self.ip_rates.len() >= MAX_RATE_LIMIT_ENTRIES {
                return false;
            }
        }

        self.ip_rates.insert(
            ip,
            IpRateWindow {
                window_start: now,
                packet_count: 1,
            },
        );
        true
    }

    fn count_active_peers_for_ip(
        &self,
        ip: IpAddr,
        now: Instant,
        exclude_peer_id: Option<&str>,
    ) -> usize {
        let ttl = self.config.peer_ttl;
        self.peers
            .iter()
            .filter(|(id, entry)| {
                exclude_peer_id.is_none_or(|ex| id.as_str() != ex)
                    && entry.public_addr.ip() == ip
                    && now.saturating_duration_since(entry.last_seen) < ttl
            })
            .count()
    }

    async fn handle_datagram(&mut self, data: &[u8], src: SocketAddr) {
        if src.port() == 0 {
            return;
        }
        let now = Instant::now();
        if !self.check_rate_limit(src.ip(), now) {
            trace!(%src, "dropping signaling datagram: per-IP rate limit exceeded");
            return;
        }
        if data.len() > MAX_SIGNAL_PACKET_BYTES {
            debug!(%src, bytes = data.len(), "dropping oversized signaling datagram");
            return;
        }

        let msg = match SignalMessage::decode(data) {
            Ok(msg) => msg,
            Err(err) => {
                trace!(%src, error = %err, "dropping malformed signaling datagram");
                return;
            }
        };

        match msg {
            SignalMessage::Register {
                peer_id,
                local_addr,
                auth_token,
            } => {
                self.handle_register(peer_id, local_addr, auth_token, src, now)
                    .await;
            }
            SignalMessage::Lookup {
                requester_peer_id,
                requester_token,
                target_peer_id,
            } => {
                self.handle_lookup(requester_peer_id, requester_token, target_peer_id, src, now)
                    .await;
            }
            SignalMessage::CheckPresence {
                requester_id,
                requester_token,
                peer_ids,
            } => {
                self.handle_check_presence(requester_id, requester_token, peer_ids, src, now)
                    .await;
            }
            SignalMessage::Registered { .. }
            | SignalMessage::PeerFound { .. }
            | SignalMessage::PunchNotify { .. }
            | SignalMessage::PeerNotFound { .. }
            | SignalMessage::PresenceStatus { .. }
            | SignalMessage::Error { .. } => {
                trace!(%src, "ignoring non-request signaling message");
            }
        }
    }

    async fn handle_register(
        &mut self,
        peer_id: String,
        local_addr: SocketAddr,
        auth_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
        src: SocketAddr,
        now: Instant,
    ) {
        enum ExistingPeerCheck {
            Absent,
            Expired,
            Authenticated,
            Unauthorized,
        }

        let ttl = self.config.peer_ttl;
        let existing_check = match self.peers.get(&peer_id) {
            Some(existing) if now.saturating_duration_since(existing.last_seen) >= ttl => {
                ExistingPeerCheck::Expired
            }
            Some(existing) => {
                if bool::from(existing.auth_token.ct_eq(&auth_token)) {
                    ExistingPeerCheck::Authenticated
                } else {
                    ExistingPeerCheck::Unauthorized
                }
            }
            None => ExistingPeerCheck::Absent,
        };

        let is_existing_unexpired = match existing_check {
            ExistingPeerCheck::Unauthorized => {
                debug!(
                    %src,
                    peer_id = %peer_id,
                    "dropping Register with mismatched auth_token for active peer"
                );
                return;
            }
            ExistingPeerCheck::Expired => {
                self.peers.remove(&peer_id);
                false
            }
            ExistingPeerCheck::Authenticated => true,
            ExistingPeerCheck::Absent => false,
        };

        if !is_existing_unexpired && self.peers.len() >= self.config.max_peers {
            self.evict_expired(now);
            if self.peers.len() >= self.config.max_peers {
                debug!(
                    %src,
                    peer_id = %peer_id,
                    max_peers = self.config.max_peers,
                    "rejecting registration: peer table full"
                );
                let reply = SignalMessage::Error {
                    message: "peer table capacity reached".to_owned(),
                };
                self.send_message(src, &reply).await;
                return;
            }
        }

        let excluded = is_existing_unexpired.then_some(peer_id.as_str());
        if self.count_active_peers_for_ip(src.ip(), now, excluded) >= self.config.max_peers_per_ip {
            self.evict_expired(now);
            if self.count_active_peers_for_ip(src.ip(), now, excluded)
                >= self.config.max_peers_per_ip
            {
                debug!(
                    %src,
                    peer_id = %peer_id,
                    max_peers_per_ip = self.config.max_peers_per_ip,
                    "rejecting registration: per-IP peer quota reached"
                );
                let reply = SignalMessage::Error {
                    message: "per-IP peer quota reached".to_owned(),
                };
                self.send_message(src, &reply).await;
                return;
            }
        }

        self.peers.insert(
            peer_id.clone(),
            PeerEntry {
                public_addr: src,
                local_addr,
                auth_token,
                last_seen: now,
            },
        );

        let reply = SignalMessage::Registered {
            peer_id,
            observed_addr: src,
            ttl_secs: self.config.advertised_ttl_secs(),
        };
        self.send_message(src, &reply).await;
    }

    async fn handle_lookup(
        &mut self,
        requester_peer_id: String,
        requester_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
        target_peer_id: String,
        src: SocketAddr,
        now: Instant,
    ) {
        let ttl = self.config.peer_ttl;
        let auth_state = match self.peers.get_mut(&requester_peer_id) {
            Some(requester) if now.saturating_duration_since(requester.last_seen) >= ttl => None,
            Some(requester)
                if requester.public_addr == src
                    && bool::from(requester.auth_token.ct_eq(&requester_token)) =>
            {
                requester.last_seen = now;
                Some(requester.local_addr)
            }
            _ => {
                debug!(
                    %src,
                    requester_peer_id = %requester_peer_id,
                    "dropping unauthenticated Lookup"
                );
                return;
            }
        };

        let Some(from_local_addr) = auth_state else {
            self.peers.remove(&requester_peer_id);
            debug!(
                %src,
                requester_peer_id = %requester_peer_id,
                "dropping Lookup from expired requester"
            );
            return;
        };

        let target = match self.peers.get(&target_peer_id) {
            Some(entry) if now.saturating_duration_since(entry.last_seen) < ttl => {
                Some((entry.public_addr, entry.local_addr))
            }
            Some(_) => {
                self.peers.remove(&target_peer_id);
                None
            }
            None => None,
        };

        let Some((target_public_addr, target_local_addr)) = target else {
            let reply = SignalMessage::PeerNotFound {
                peer_id: target_peer_id,
            };
            self.send_message(src, &reply).await;
            return;
        };

        let is_self_lookup = target_peer_id == requester_peer_id && target_public_addr == src;

        let found = SignalMessage::PeerFound {
            peer_id: target_peer_id,
            public_addr: target_public_addr,
            local_addr: target_local_addr,
        };
        self.send_message(src, &found).await;

        if !is_self_lookup {
            let notify = SignalMessage::PunchNotify {
                from_peer_id: requester_peer_id,
                from_public_addr: src,
                from_local_addr,
            };
            self.send_message(target_public_addr, &notify).await;
        }
    }

    async fn handle_check_presence(
        &mut self,
        requester_id: String,
        requester_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
        peer_ids: Vec<String>,
        src: SocketAddr,
        now: Instant,
    ) {
        if peer_ids.len() > MAX_PRESENCE_QUERY_PEERS {
            return;
        }

        enum RequesterAuth {
            Authorized,
            Expired,
            Unauthorized,
        }

        let ttl = self.config.peer_ttl;
        let auth = match self.peers.get_mut(&requester_id) {
            Some(requester) if now.saturating_duration_since(requester.last_seen) >= ttl => {
                RequesterAuth::Expired
            }
            Some(requester)
                if requester.public_addr.ip() == src.ip()
                    && bool::from(requester.auth_token.ct_eq(&requester_token)) =>
            {
                requester.last_seen = now;
                RequesterAuth::Authorized
            }
            _ => RequesterAuth::Unauthorized,
        };

        match auth {
            RequesterAuth::Authorized => {}
            RequesterAuth::Expired => {
                self.peers.remove(&requester_id);
                debug!(
                    %src,
                    requester_id = %requester_id,
                    "dropping CheckPresence from expired requester"
                );
                return;
            }
            RequesterAuth::Unauthorized => {
                debug!(
                    %src,
                    requester_id = %requester_id,
                    "dropping unauthenticated CheckPresence"
                );
                return;
            }
        }

        let masked_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
        let mut seen: HashSet<&str> = HashSet::with_capacity(peer_ids.len());
        let mut online_peers: Vec<(String, SocketAddr)> = Vec::new();
        for peer_id in &peer_ids {
            if !seen.insert(peer_id.as_str()) {
                continue;
            }
            let Some(entry) = self.peers.get(peer_id) else {
                continue;
            };
            if now.saturating_duration_since(entry.last_seen) < ttl {
                online_peers.push((peer_id.clone(), masked_addr));
                let probe = SignalMessage::PresenceStatus {
                    online_peers: online_peers.clone(),
                };
                if probe.encode().is_err() {
                    online_peers.pop();
                    break;
                }
            }
        }

        let reply = SignalMessage::PresenceStatus { online_peers };
        self.send_message(src, &reply).await;
    }

    async fn send_message(&self, target: SocketAddr, msg: &SignalMessage) {
        match msg.encode() {
            Ok(bytes) => {
                if let Err(err) = self.socket.send_to(&bytes, target).await {
                    debug!(%target, error = %err, "failed to send signaling datagram");
                }
            }
            Err(err) => {
                warn!(%target, error = %err, "failed to encode outbound signaling message");
            }
        }
    }
}
