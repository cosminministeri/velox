use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use subtle::ConstantTimeEq as _;
use tokio::net::UdpSocket;
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;
use tracing::{debug, trace, warn};

use crate::protocol::{
    is_transient_udp_recv_error, parse_relay_header, parse_user_tag, SignalMessage, SignalingError,
    MAX_PRESENCE_QUERY_PEERS, MAX_RELAY_PACKET_BYTES, MAX_SIGNAL_PACKET_BYTES, RELAY_TOKEN_LEN,
    SIGNAL_AUTH_TOKEN_LEN,
};

pub const DEFAULT_MAX_PEERS: usize = 4096;
pub const DEFAULT_MAX_PEERS_PER_IP: usize = 8;
pub const DEFAULT_MAX_PACKETS_PER_SEC_PER_IP: u32 = 30;
pub const MAX_RATE_LIMIT_ENTRIES: usize = 8192;
pub const DEFAULT_PEER_TTL: Duration = Duration::from_secs(60);

pub const DEFAULT_RELAY_TTL: Duration = Duration::from_secs(90);
pub const DEFAULT_RELAY_PEER_IDLE_TTL: Duration = Duration::from_secs(25);
pub const DEFAULT_MAX_RELAY_SESSIONS: usize = 256;
pub const DEFAULT_RELAY_MAX_PACKETS_PER_SEC_PER_IP: u32 = 12_000;
pub const DEFAULT_RELAY_MAX_NEW_SESSIONS_PER_MIN_PER_IP: u32 = 30;
const RELAY_NEW_SESSION_WINDOW: Duration = Duration::from_secs(60);

const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(1);
const MIN_EVICT_INTERVAL: Duration = Duration::from_millis(50);
const MAX_EVICT_INTERVAL: Duration = Duration::from_secs(10);
const TAG_CODE_SPACE: u64 = 100_000;
const TAG_PERM_STEP: u64 = 79_193;
const TAG_RENAME_MAX_PER_WINDOW: usize = 3;
const TAG_RENAME_WINDOW: Duration = Duration::from_secs(600);
const LOOKUP_TAG_FAIL_MAX_PER_WINDOW: usize = 10;
const LOOKUP_TAG_FAIL_WINDOW: Duration = Duration::from_secs(300);

static TAG_FALLBACK_COUNTER: AtomicU64 = AtomicU64::new(1);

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

#[derive(Debug, Clone)]
struct TagOwner {
    peer_id: String,
    canonical_tag: String,
    owner_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
}

#[derive(Debug, Default)]
struct FailedTagLookupState {
    failures: Vec<Instant>,
    blocked_until: Option<Instant>,
}

#[derive(Debug)]
pub struct SignalingServer {
    socket: UdpSocket,
    local_addr: SocketAddr,
    config: SignalingServerConfig,
    peers: HashMap<String, PeerEntry>,
    tag_owners: HashMap<String, TagOwner>,
    peer_tags: HashMap<(String, [u8; SIGNAL_AUTH_TOKEN_LEN]), String>,
    ever_issued_tags: HashSet<String>,
    ip_rates: HashMap<IpAddr, IpRateWindow>,
    ip_tag_renames: HashMap<IpAddr, Vec<Instant>>,
    ip_failed_tag_lookups: HashMap<IpAddr, FailedTagLookupState>,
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
            tag_owners: HashMap::new(),
            peer_tags: HashMap::new(),
            ever_issued_tags: HashSet::new(),
            ip_rates: HashMap::new(),
            ip_tag_renames: HashMap::new(),
            ip_failed_tag_lookups: HashMap::new(),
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
        self.ip_tag_renames.retain(|_, timestamps| {
            timestamps.retain(|&ts| now.saturating_duration_since(ts) < TAG_RENAME_WINDOW);
            !timestamps.is_empty()
        });
        self.ip_failed_tag_lookups.retain(|_, state| {
            state
                .failures
                .retain(|&ts| now.saturating_duration_since(ts) < LOOKUP_TAG_FAIL_WINDOW);
            if state.blocked_until.is_some_and(|u| now >= u) {
                state.blocked_until = None;
            }
            !state.failures.is_empty() || state.blocked_until.is_some()
        });
    }

    fn check_and_record_tag_rename(&mut self, ip: IpAddr, now: Instant) -> bool {
        if !self.ip_tag_renames.contains_key(&ip)
            && self.ip_tag_renames.len() >= MAX_RATE_LIMIT_ENTRIES
        {
            self.evict_stale_rate_limits(now);
            if self.ip_tag_renames.len() >= MAX_RATE_LIMIT_ENTRIES {
                return false;
            }
        }
        let timestamps = self.ip_tag_renames.entry(ip).or_default();
        timestamps.retain(|&ts| now.saturating_duration_since(ts) < TAG_RENAME_WINDOW);
        if timestamps.len() >= TAG_RENAME_MAX_PER_WINDOW {
            return false;
        }
        timestamps.push(now);
        true
    }

    fn is_tag_lookup_blocked(&mut self, ip: IpAddr, now: Instant) -> bool {
        let Some(state) = self.ip_failed_tag_lookups.get_mut(&ip) else {
            return false;
        };
        if let Some(until) = state.blocked_until {
            if now < until {
                return true;
            }
            state.blocked_until = None;
            state.failures.clear();
        }
        false
    }

    fn record_failed_tag_lookup(&mut self, ip: IpAddr, now: Instant) {
        if !self.ip_failed_tag_lookups.contains_key(&ip)
            && self.ip_failed_tag_lookups.len() >= MAX_RATE_LIMIT_ENTRIES
        {
            self.evict_stale_rate_limits(now);
            if self.ip_failed_tag_lookups.len() >= MAX_RATE_LIMIT_ENTRIES {
                return;
            }
        }
        let state = self.ip_failed_tag_lookups.entry(ip).or_default();
        state
            .failures
            .retain(|&ts| now.saturating_duration_since(ts) < LOOKUP_TAG_FAIL_WINDOW);
        state.failures.push(now);
        if state.failures.len() >= LOOKUP_TAG_FAIL_MAX_PER_WINDOW {
            state.blocked_until = now.checked_add(LOOKUP_TAG_FAIL_WINDOW);
        }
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
            SignalMessage::RegisterTag {
                peer_id,
                user_tag,
                local_addr,
                auth_token,
            } => {
                self.handle_register_tag(peer_id, user_tag, local_addr, auth_token, src, now)
                    .await;
            }
            SignalMessage::LookupByTag {
                requester_peer_id,
                requester_token,
                target_tag,
            } => {
                self.handle_lookup_by_tag(
                    requester_peer_id,
                    requester_token,
                    target_tag,
                    src,
                    now,
                )
                .await;
            }
            SignalMessage::Registered { .. }
            | SignalMessage::PeerFound { .. }
            | SignalMessage::PunchNotify { .. }
            | SignalMessage::PeerNotFound { .. }
            | SignalMessage::PresenceStatus { .. }
            | SignalMessage::TagRegistered { .. }
            | SignalMessage::PeerFoundByTag { .. }
            | SignalMessage::Error { .. } => {
                trace!(%src, "ignoring non-request signaling message");
            }
        }
    }

    async fn upsert_registered_peer(
        &mut self,
        peer_id: &str,
        local_addr: SocketAddr,
        auth_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
        src: SocketAddr,
        now: Instant,
    ) -> bool {
        enum ExistingPeerCheck {
            Absent,
            Expired,
            Authenticated,
            Unauthorized,
        }

        let ttl = self.config.peer_ttl;
        let existing_check = match self.peers.get(peer_id) {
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
                return false;
            }
            ExistingPeerCheck::Expired => {
                self.peers.remove(peer_id);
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
                return false;
            }
        }

        let excluded = is_existing_unexpired.then_some(peer_id);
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
                return false;
            }
        }

        self.peers.insert(
            peer_id.to_owned(),
            PeerEntry {
                public_addr: src,
                local_addr,
                auth_token,
                last_seen: now,
            },
        );
        true
    }

    fn tag_registry_cap(&self) -> usize {
        self.config.max_peers.saturating_mul(4).max(16)
    }

    fn record_issued_tag(&mut self, lower_tag: String) {
        let cap = self.tag_registry_cap();
        if self.ever_issued_tags.contains(&lower_tag) {
            return;
        }
        if self.ever_issued_tags.len() >= cap {
            let target_remove = (cap / 4).max(1);
            let to_remove: Vec<String> = self
                .ever_issued_tags
                .iter()
                .filter(|t| !self.tag_owners.contains_key(*t))
                .take(target_remove)
                .cloned()
                .collect();
            for old in to_remove {
                self.ever_issued_tags.remove(&old);
            }
        }
        if self.ever_issued_tags.len() < cap {
            self.ever_issued_tags.insert(lower_tag);
        }
    }

    fn prune_offline_tag_owners_if_needed(&mut self) {
        let cap = self.tag_registry_cap();
        if self.tag_owners.len() < cap {
            return;
        }
        let target_remove = (cap / 4).max(1);
        let offline: Vec<(String, String, [u8; SIGNAL_AUTH_TOKEN_LEN])> = self
            .tag_owners
            .iter()
            .filter(|(_, owner)| {
                self.peers
                    .get(&owner.peer_id)
                    .is_none_or(|e| !bool::from(e.auth_token.ct_eq(&owner.owner_token)))
            })
            .take(target_remove)
            .map(|(tag, owner)| (tag.clone(), owner.peer_id.clone(), owner.owner_token))
            .collect();
        for (lower_tag, owner_peer_id, owner_token) in offline {
            self.tag_owners.remove(&lower_tag);
            let key = (owner_peer_id, owner_token);
            if self
                .peer_tags
                .get(&key)
                .is_some_and(|t| t.eq_ignore_ascii_case(&lower_tag))
            {
                self.peer_tags.remove(&key);
            }
        }
    }

    fn claim_or_assign_unique_tag(
        &mut self,
        peer_id: &str,
        auth_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
        requested_tag: &str,
        src_ip: IpAddr,
        now: Instant,
    ) -> Result<String, &'static str> {
        let (username, _code) =
            parse_user_tag(requested_tag).ok_or("invalid user_tag format")?;
        let requested_lower = requested_tag.to_ascii_lowercase();

        let owned_by_same_peer = self.tag_owners.get(&requested_lower).is_some_and(|owner| {
            owner.peer_id == peer_id && bool::from(owner.owner_token.ct_eq(&auth_token))
        });
        let claimed_by_other = self.tag_owners.contains_key(&requested_lower) && !owned_by_same_peer;
        let previously_retired =
            !owned_by_same_peer && self.ever_issued_tags.contains(&requested_lower);

        let peer_key = (peer_id.to_owned(), auth_token);
        let prev_tag = self.peer_tags.get(&peer_key).cloned();
        let is_rename = prev_tag
            .as_deref()
            .is_some_and(|prev| !prev.eq_ignore_ascii_case(requested_tag));
        if is_rename && !self.check_and_record_tag_rename(src_ip, now) {
            return Err("tag rename rate limit reached");
        }

        let final_tag = if !claimed_by_other && !previously_retired {
            requested_tag.to_owned()
        } else {
            // Collision or retired tag: pick a guaranteed-unused 5-digit code for `username`
            // using a full-period bijective permutation seeded by CSPRNG.
            let mut seed_bytes = [0u8; 8];
            if getrandom::getrandom(&mut seed_bytes).is_err() {
                let nanos = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0u64, |d| d.as_nanos() as u64);
                let seq = TAG_FALLBACK_COUNTER.fetch_add(1, Ordering::Relaxed);
                let mixed = nanos ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
                seed_bytes = mixed.to_be_bytes();
            }
            let seed = u64::from_be_bytes(seed_bytes) % TAG_CODE_SPACE;
            let user_lower = username.to_ascii_lowercase();
            let mut chosen = None;
            for step in 0..TAG_CODE_SPACE {
                let code_num = (seed + step * TAG_PERM_STEP) % TAG_CODE_SPACE;
                let candidate_lower = format!("{user_lower}#{code_num:05}");
                if !self.tag_owners.contains_key(&candidate_lower)
                    && !self.ever_issued_tags.contains(&candidate_lower)
                {
                    chosen = Some(format!("{username}#{code_num:05}"));
                    break;
                }
            }
            chosen.ok_or("no available tag discriminator for username")?
        };

        let final_lower = final_tag.to_ascii_lowercase();
        if let Some(prev) = prev_tag {
            let prev_lower = prev.to_ascii_lowercase();
            if prev_lower != final_lower {
                if self.tag_owners.get(&prev_lower).is_some_and(|owner| {
                    owner.peer_id == peer_id && bool::from(owner.owner_token.ct_eq(&auth_token))
                }) {
                    self.tag_owners.remove(&prev_lower);
                }
                self.record_issued_tag(prev_lower);
            }
        }

        self.prune_offline_tag_owners_if_needed();
        self.tag_owners.insert(
            final_lower.clone(),
            TagOwner {
                peer_id: peer_id.to_owned(),
                canonical_tag: final_tag.clone(),
                owner_token: auth_token,
            },
        );
        self.peer_tags.insert(peer_key, final_tag.clone());
        self.record_issued_tag(final_lower);
        Ok(final_tag)
    }

    async fn handle_register(
        &mut self,
        peer_id: String,
        local_addr: SocketAddr,
        auth_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
        src: SocketAddr,
        now: Instant,
    ) {
        if !self
            .upsert_registered_peer(&peer_id, local_addr, auth_token, src, now)
            .await
        {
            return;
        }

        let reply = SignalMessage::Registered {
            peer_id,
            observed_addr: src,
            ttl_secs: self.config.advertised_ttl_secs(),
        };
        self.send_message(src, &reply).await;
    }

    async fn handle_register_tag(
        &mut self,
        peer_id: String,
        user_tag: String,
        local_addr: SocketAddr,
        auth_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
        src: SocketAddr,
        now: Instant,
    ) {
        if !self
            .upsert_registered_peer(&peer_id, local_addr, auth_token, src, now)
            .await
        {
            return;
        }

        let final_tag = match self.claim_or_assign_unique_tag(
            &peer_id,
            auth_token,
            &user_tag,
            src.ip(),
            now,
        ) {
            Ok(tag) => tag,
            Err(err_msg) => {
                let reply = SignalMessage::Error {
                    message: err_msg.to_owned(),
                };
                self.send_message(src, &reply).await;
                return;
            }
        };

        let reply = SignalMessage::TagRegistered {
            peer_id,
            user_tag: final_tag,
            observed_addr: src,
            ttl_secs: self.config.advertised_ttl_secs(),
        };
        self.send_message(src, &reply).await;
    }

    async fn handle_lookup_by_tag(
        &mut self,
        requester_peer_id: String,
        requester_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
        target_tag: String,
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
                    "dropping unauthenticated LookupByTag"
                );
                return;
            }
        };

        let Some(from_local_addr) = auth_state else {
            self.peers.remove(&requester_peer_id);
            debug!(
                %src,
                requester_peer_id = %requester_peer_id,
                "dropping LookupByTag from expired requester"
            );
            return;
        };

        if self.is_tag_lookup_blocked(src.ip(), now) {
            trace!(
                %src,
                requester_peer_id = %requester_peer_id,
                "silently dropping LookupByTag: per-IP failed lookup rate limit active"
            );
            return;
        }

        let target_lower = target_tag.to_ascii_lowercase();
        let maybe_owner = self.tag_owners.get(&target_lower).cloned();
        let target = match maybe_owner {
            Some(owner) => match self.peers.get(&owner.peer_id) {
                Some(entry)
                    if now.saturating_duration_since(entry.last_seen) < ttl
                        && bool::from(entry.auth_token.ct_eq(&owner.owner_token)) =>
                {
                    Some((
                        owner.peer_id,
                        owner.canonical_tag,
                        entry.public_addr,
                        entry.local_addr,
                    ))
                }
                Some(entry) if now.saturating_duration_since(entry.last_seen) >= ttl => {
                    self.peers.remove(&owner.peer_id);
                    None
                }
                _ => None,
            },
            None => None,
        };

        let Some((target_peer_id, canonical_tag, target_public_addr, target_local_addr)) = target
        else {
            self.record_failed_tag_lookup(src.ip(), now);
            let reply = SignalMessage::PeerNotFound {
                peer_id: target_tag,
            };
            self.send_message(src, &reply).await;
            return;
        };

        let is_self_lookup = target_peer_id == requester_peer_id && target_public_addr == src;

        let found = SignalMessage::PeerFoundByTag {
            peer_id: target_peer_id,
            user_tag: canonical_tag,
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

/// Configuration for the zero-knowledge `RLY1` E2E UDP relay server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelayServerConfig {
    pub max_sessions: usize,
    pub session_ttl: Duration,
    pub peer_idle_ttl: Duration,
    pub max_packets_per_sec_per_ip: u32,
    pub max_new_sessions_per_min_per_ip: u32,
}

impl Default for RelayServerConfig {
    fn default() -> Self {
        Self {
            max_sessions: DEFAULT_MAX_RELAY_SESSIONS,
            session_ttl: DEFAULT_RELAY_TTL,
            peer_idle_ttl: DEFAULT_RELAY_PEER_IDLE_TTL,
            max_packets_per_sec_per_ip: DEFAULT_RELAY_MAX_PACKETS_PER_SEC_PER_IP,
            max_new_sessions_per_min_per_ip: DEFAULT_RELAY_MAX_NEW_SESSIONS_PER_MIN_PER_IP,
        }
    }
}

impl RelayServerConfig {
    pub fn validate(&self) -> Result<(), SignalingError> {
        if self.max_sessions == 0 {
            return Err(SignalingError::InvalidConfig(
                "relay max_sessions must be greater than zero",
            ));
        }
        if self.session_ttl.is_zero() {
            return Err(SignalingError::InvalidConfig(
                "relay session_ttl must be greater than zero",
            ));
        }
        if self.peer_idle_ttl.is_zero() {
            return Err(SignalingError::InvalidConfig(
                "relay peer_idle_ttl must be greater than zero",
            ));
        }
        if self.max_packets_per_sec_per_ip == 0 {
            return Err(SignalingError::InvalidConfig(
                "relay max_packets_per_sec_per_ip must be greater than zero",
            ));
        }
        if self.max_new_sessions_per_min_per_ip == 0 {
            return Err(SignalingError::InvalidConfig(
                "relay max_new_sessions_per_min_per_ip must be greater than zero",
            ));
        }
        Ok(())
    }

    fn evict_interval(&self) -> Duration {
        (self.session_ttl / 2).clamp(MIN_EVICT_INTERVAL, MAX_EVICT_INTERVAL)
    }
}

#[derive(Debug, Clone, Copy)]
struct RelaySession {
    peer_a: SocketAddr,
    peer_a_last_seen: Instant,
    peer_b: Option<SocketAddr>,
    peer_b_last_seen: Option<Instant>,
    last_activity: Instant,
}

/// Zero-knowledge `RLY1` UDP relay that pairs two endpoints `(peer_a, peer_b)` by a 16-byte
/// `session_token` and forwards opaque encrypted QUIC datagrams zero-copy between them.
///
/// Security properties:
/// - Never inspects or terminates TLS 1.3 (end-to-end encrypted between client and host).
/// - Zero amplification: never sends any response to unregistered or unpaired senders.
/// - Rejects 3rd-party injection into already-paired `(peer_a, peer_b)` sessions.
/// - Bounds active sessions (`max_sessions`, default 256), TTL (`90s`), and per-IP rates.
#[derive(Debug)]
pub struct VeloxSignalingRelay {
    socket: UdpSocket,
    local_addr: SocketAddr,
    config: RelayServerConfig,
    sessions: HashMap<[u8; RELAY_TOKEN_LEN], RelaySession>,
    ip_pkt_rates: HashMap<IpAddr, IpRateWindow>,
    ip_new_session_rates: HashMap<IpAddr, IpRateWindow>,
}

impl VeloxSignalingRelay {
    pub async fn bind(
        addr: SocketAddr,
        config: RelayServerConfig,
    ) -> Result<Self, SignalingError> {
        config.validate()?;
        let socket = UdpSocket::bind(addr).await?;
        let local_addr = socket.local_addr()?;
        Ok(Self {
            socket,
            local_addr,
            config,
            sessions: HashMap::with_capacity(config.max_sessions.min(512)),
            ip_pkt_rates: HashMap::new(),
            ip_new_session_rates: HashMap::new(),
        })
    }

    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub const fn config(&self) -> RelayServerConfig {
        self.config
    }

    pub async fn run(
        mut self,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<(), SignalingError> {
        if *shutdown.borrow() {
            return Ok(());
        }

        let mut buf = [0u8; MAX_RELAY_PACKET_BYTES + 1];
        let mut evict_tick = tokio::time::interval(self.config.evict_interval());
        evict_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        evict_tick.tick().await;

        loop {
            tokio::select! {
                changed = shutdown.changed() => {
                    match changed {
                        Ok(()) if *shutdown.borrow() => {
                            debug!(local_addr = %self.local_addr, "E2E UDP relay shutting down");
                            break;
                        }
                        Ok(()) => {}
                        Err(_) => {
                            debug!(local_addr = %self.local_addr, "shutdown channel closed; stopping relay");
                            break;
                        }
                    }
                }
                _ = evict_tick.tick() => {
                    let now = Instant::now();
                    let evicted = self.evict_expired(now);
                    self.evict_stale_rates(now);
                    if evicted > 0 {
                        debug!(
                            evicted,
                            active_sessions = self.sessions.len(),
                            "evicted expired relay sessions"
                        );
                    }
                }
                recv_res = self.socket.recv_from(&mut buf) => {
                    match recv_res {
                        Ok((len, src)) => {
                            self.handle_packet(&buf[..len], src).await;
                        }
                        Err(err) if is_transient_udp_recv_error(&err) => {
                            trace!(error = %err, "ignoring transient UDP recv error in relay");
                        }
                        Err(err) => {
                            warn!(error = %err, "UDP recv error in E2E relay");
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    }
                }
            }
        }

        Ok(())
    }

    fn evict_expired(&mut self, now: Instant) -> usize {
        let ttl = self.config.session_ttl;
        let before = self.sessions.len();
        self.sessions
            .retain(|_, s| now.saturating_duration_since(s.last_activity) < ttl);
        before.saturating_sub(self.sessions.len())
    }

    fn evict_stale_rates(&mut self, now: Instant) {
        self.ip_pkt_rates.retain(|_, w| {
            now.saturating_duration_since(w.window_start) < RATE_LIMIT_WINDOW
        });
        self.ip_new_session_rates.retain(|_, w| {
            now.saturating_duration_since(w.window_start) < RELAY_NEW_SESSION_WINDOW
        });
    }

    fn check_pkt_rate(&mut self, ip: IpAddr, now: Instant) -> bool {
        if let Some(window) = self.ip_pkt_rates.get_mut(&ip) {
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
        if self.ip_pkt_rates.len() >= MAX_RATE_LIMIT_ENTRIES {
            self.evict_stale_rates(now);
            if self.ip_pkt_rates.len() >= MAX_RATE_LIMIT_ENTRIES {
                return false;
            }
        }
        self.ip_pkt_rates.insert(
            ip,
            IpRateWindow {
                window_start: now,
                packet_count: 1,
            },
        );
        true
    }

    fn check_new_session_rate(&mut self, ip: IpAddr, now: Instant) -> bool {
        if let Some(window) = self.ip_new_session_rates.get_mut(&ip) {
            if now.saturating_duration_since(window.window_start) >= RELAY_NEW_SESSION_WINDOW {
                window.window_start = now;
                window.packet_count = 1;
                return true;
            }
            if window.packet_count >= self.config.max_new_sessions_per_min_per_ip {
                return false;
            }
            window.packet_count = window.packet_count.saturating_add(1);
            return true;
        }
        if self.ip_new_session_rates.len() >= MAX_RATE_LIMIT_ENTRIES {
            self.evict_stale_rates(now);
            if self.ip_new_session_rates.len() >= MAX_RATE_LIMIT_ENTRIES {
                return false;
            }
        }
        self.ip_new_session_rates.insert(
            ip,
            IpRateWindow {
                window_start: now,
                packet_count: 1,
            },
        );
        true
    }

    async fn handle_packet(&mut self, packet: &[u8], src: SocketAddr) {
        if src.port() == 0 {
            return;
        }
        let now = Instant::now();
        if !self.check_pkt_rate(src.ip(), now) {
            trace!(%src, "dropping relay datagram: per-IP packet rate limit exceeded");
            return;
        }
        let Some((token, payload)) = parse_relay_header(packet) else {
            return;
        };

        let ttl = self.config.session_ttl;
        if self
            .sessions
            .get(&token)
            .is_some_and(|s| now.saturating_duration_since(s.last_activity) >= ttl)
        {
            self.sessions.remove(&token);
        }

        let peer_idle_ttl = self.config.peer_idle_ttl;
        let forward_target: Option<SocketAddr> = match self.sessions.get_mut(&token) {
            Some(session) => {
                if src == session.peer_a {
                    session.peer_a_last_seen = now;
                    session.last_activity = now;
                    // Clear an idle peer_b slot without letting peer_a keepalives renew it.
                    if session.peer_b.is_some()
                        && session
                            .peer_b_last_seen
                            .is_none_or(|ts| now.saturating_duration_since(ts) >= peer_idle_ttl)
                    {
                        session.peer_b = None;
                        session.peer_b_last_seen = None;
                    }
                    session.peer_b
                } else if session.peer_b == Some(src) {
                    session.peer_b_last_seen = Some(now);
                    session.last_activity = now;
                    if now.saturating_duration_since(session.peer_a_last_seen) >= peer_idle_ttl {
                        // peer_a went idle past peer_idle_ttl: promote active peer_b into peer_a
                        // so a reconnecting peer can cleanly take peer_b.
                        session.peer_a = src;
                        session.peer_a_last_seen = now;
                        session.peer_b = None;
                        session.peer_b_last_seen = None;
                        None
                    } else {
                        Some(session.peer_a)
                    }
                } else if session.peer_b.is_none() {
                    if now.saturating_duration_since(session.peer_a_last_seen) >= peer_idle_ttl {
                        // Existing sole peer_a is already idle past peer_idle_ttl: replace it.
                        session.peer_a = src;
                        session.peer_a_last_seen = now;
                        session.last_activity = now;
                        None
                    } else {
                        session.peer_b = Some(src);
                        session.peer_b_last_seen = Some(now);
                        session.last_activity = now;
                        Some(session.peer_a)
                    }
                } else {
                    let peer_a_expired =
                        now.saturating_duration_since(session.peer_a_last_seen) >= peer_idle_ttl;
                    let peer_b_expired = session
                        .peer_b_last_seen
                        .is_none_or(|ts| now.saturating_duration_since(ts) >= peer_idle_ttl);

                    if peer_a_expired && peer_b_expired {
                        session.peer_a = src;
                        session.peer_a_last_seen = now;
                        session.peer_b = None;
                        session.peer_b_last_seen = None;
                        session.last_activity = now;
                        None
                    } else if peer_b_expired {
                        session.peer_b = Some(src);
                        session.peer_b_last_seen = Some(now);
                        session.last_activity = now;
                        Some(session.peer_a)
                    } else if peer_a_expired {
                        session.peer_a = src;
                        session.peer_a_last_seen = now;
                        session.last_activity = now;
                        session.peer_b
                    } else {
                        // Both peer_a and peer_b are active within peer_idle_ttl: reject 3rd endpoint (anti-hijack).
                        trace!(%src, "dropping relay packet from unauthorized 3rd endpoint");
                        return;
                    }
                }
            }
            None => {
                if !self.check_new_session_rate(src.ip(), now) {
                    trace!(%src, "dropping new relay session: per-IP session rate limit exceeded");
                    return;
                }
                if self.sessions.len() >= self.config.max_sessions {
                    self.evict_expired(now);
                    if self.sessions.len() >= self.config.max_sessions {
                        trace!(%src, max = self.config.max_sessions, "dropping new relay session: cap reached");
                        return;
                    }
                }
                self.sessions.insert(
                    token,
                    RelaySession {
                        peer_a: src,
                        peer_a_last_seen: now,
                        peer_b: None,
                        peer_b_last_seen: None,
                        last_activity: now,
                    },
                );
                None
            }
        };

        // Zero-copy forward opaque bytes (keepalive packets with empty payload are not forwarded).
        if !payload.is_empty() {
            if let Some(target) = forward_target {
                let _ = self.socket.send_to(packet, target).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{lookup_peer_by_tag, recv_punch_notify, register_peer, register_peer_with_tag};
    use crate::protocol::generate_auth_token;

    #[tokio::test]
    async fn tag_hijack_after_ttl_expiry_is_blocked_by_owner_token() {
        let cfg = SignalingServerConfig {
            peer_ttl: Duration::from_millis(80),
            ..SignalingServerConfig::default()
        };
        let server = SignalingServer::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), cfg)
            .await
            .expect("bind signaling");
        let server_addr = server.local_addr();
        let (sd_tx, sd_rx) = watch::channel(false);
        let task = tokio::spawn(server.run(sd_rx));

        let victim = UdpSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .expect("victim sock");
        let attacker = UdpSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .expect("attacker sock");
        let observer = UdpSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .expect("observer sock");

        let tok_victim = generate_auth_token().expect("tok victim");
        let tok_attacker = generate_auth_token().expect("tok attacker");
        let tok_observer = generate_auth_token().expect("tok observer");
        let lan = SocketAddr::from((Ipv4Addr::new(192, 168, 1, 10), 47984));
        let timeout = Duration::from_secs(2);

        // 1. Victim claims Alice#12345 with tok_victim.
        let reg_v = register_peer_with_tag(
            &victim,
            server_addr,
            "VLX-ALICE-0001",
            "Alice#12345",
            lan,
            tok_victim,
            timeout,
        )
        .await
        .expect("victim registers");
        assert_eq!(reg_v.user_tag, "Alice#12345");

        // 2. Victim goes offline (TTL expires).
        tokio::time::sleep(Duration::from_millis(120)).await;

        // 3. Attacker uses the EXACT same peer_id ("VLX-ALICE-0001") with a different token
        //    attempting to hijack Alice#12345 -> MUST be assigned a DIFFERENT #YYYYY!
        let reg_a = register_peer_with_tag(
            &attacker,
            server_addr,
            "VLX-ALICE-0001",
            "Alice#12345",
            lan,
            tok_attacker,
            timeout,
        )
        .await
        .expect("attacker gets non-hijacked tag");
        assert!(reg_a.user_tag.starts_with("Alice#"));
        assert_ne!(
            reg_a.user_tag, "Alice#12345",
            "attacker must NEVER hijack victim's tag after TTL expiry"
        );

        // 4. LookupByTag("Alice#12345") must NOT resolve to attacker's IP (returns PeerNotFound)!
        register_peer(&observer, server_addr, "VLX-OBS-0001", lan, tok_observer, timeout)
            .await
            .expect("observer registers");
        let err = lookup_peer_by_tag(
            &observer,
            server_addr,
            "VLX-OBS-0001",
            tok_observer,
            "Alice#12345",
            timeout,
        )
        .await
        .expect_err("offline victim tag must NOT resolve to attacker");
        assert!(matches!(err, SignalingError::PeerNotFound(_)));

        // 5. Once attacker expires and victim reconnects with tok_victim, victim keeps Alice#12345.
        tokio::time::sleep(Duration::from_millis(120)).await;
        let reg_v2 = register_peer_with_tag(
            &victim,
            server_addr,
            "VLX-ALICE-0001",
            "Alice#12345",
            lan,
            tok_victim,
            timeout,
        )
        .await
        .expect("victim reclaims own tag with matching token");
        assert_eq!(reg_v2.user_tag, "Alice#12345");

        let _ = sd_tx.send(true);
        let _ = task.await;
    }

    #[tokio::test]
    async fn failed_lookup_by_tag_anti_enumeration_and_rename_rate_limits() {
        let cfg = SignalingServerConfig {
            max_packets_per_sec_per_ip: 100,
            ..SignalingServerConfig::default()
        };
        let server = SignalingServer::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), cfg)
            .await
            .expect("bind signaling");
        let server_addr = server.local_addr();
        let (sd_tx, sd_rx) = watch::channel(false);
        let task = tokio::spawn(server.run(sd_rx));

        let host_sock = UdpSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .expect("host sock");
        let scanner = UdpSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .expect("scanner sock");
        let tok_host = generate_auth_token().expect("tok host");
        let tok_scan = generate_auth_token().expect("tok scan");
        let lan = SocketAddr::from((Ipv4Addr::new(192, 168, 1, 22), 47984));
        let timeout = Duration::from_secs(2);

        register_peer_with_tag(
            &host_sock,
            server_addr,
            "VLX-HOST-0001",
            "Target#55555",
            lan,
            tok_host,
            timeout,
        )
        .await
        .expect("host registers tag");

        // Per-IP tag-rename limit: 3 distinct renames succeed, 4th returns ServerError.
        for idx in 1..=3u32 {
            let tag = format!("TargetRen{idx}#55555");
            let r = register_peer_with_tag(
                &host_sock,
                server_addr,
                "VLX-HOST-0001",
                &tag,
                lan,
                tok_host,
                timeout,
            )
            .await
            .expect("rename within 3/10m succeeds");
            assert_eq!(r.user_tag, tag);
        }
        let fourth_err = register_peer_with_tag(
            &host_sock,
            server_addr,
            "VLX-HOST-0001",
            "TargetRen4#55555",
            lan,
            tok_host,
            timeout,
        )
        .await
        .expect_err("4th tag rename from same IP must fail");
        assert!(matches!(fourth_err, SignalingError::ServerError(_)));

        // Failed LookupByTag anti-enumeration: 10 PeerNotFound replies allowed, 11th silently dropped!
        register_peer(&scanner, server_addr, "VLX-SCAN-0001", lan, tok_scan, timeout)
            .await
            .expect("scanner registers");
        for i in 0..LOOKUP_TAG_FAIL_MAX_PER_WINDOW {
            let err = lookup_peer_by_tag(
                &scanner,
                server_addr,
                "VLX-SCAN-0001",
                tok_scan,
                &format!("Guess#{i:05}"),
                timeout,
            )
            .await
            .expect_err("unknown tag returns PeerNotFound");
            assert!(
                matches!(err, SignalingError::PeerNotFound(_)),
                "attempt {} expected PeerNotFound, got {err:?}",
                i + 1
            );
        }

        // 11th LookupByTag (even targeting a real online tag!) MUST be silently dropped (Timeout)
        // and MUST NOT send a PunchNotify to the host!
        let blocked = lookup_peer_by_tag(
            &scanner,
            server_addr,
            "VLX-SCAN-0001",
            tok_scan,
            "TargetRen3#55555",
            Duration::from_millis(120),
        )
        .await
        .expect_err("11th lookup must be silently dropped");
        assert!(matches!(blocked, SignalingError::Timeout(_)));

        let no_punch = recv_punch_notify(&host_sock, server_addr, Duration::from_millis(120)).await;
        assert!(matches!(no_punch, Err(SignalingError::Timeout(_))));

        let _ = sd_tx.send(true);
        let _ = task.await;
    }
}
