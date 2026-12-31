use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use bytes::BytesMut;
use ciri_transport::{RegisterPkResult, RelayResponse};
use serde::Serialize;
use tokio::net::TcpStream;
use tokio::sync::oneshot;

use crate::config::ServerConfig;

const MAX_PEER_ID_LEN: usize = 128;

#[derive(Clone, Debug)]
pub struct PeerRecord {
    pub uuid: Vec<u8>,
    pub pk: Vec<u8>,
    pub udp_addr: SocketAddr,
    pub last_seen: Instant,
}

pub struct PendingSignal {
    pub tx: oneshot::Sender<RelayResponse>,
    pub created_at: Instant,
}

pub struct WaitingPeer {
    pub stream: TcpStream,
    pub leftover: BytesMut,
}

struct RelayWaiter {
    tx: oneshot::Sender<WaitingPeer>,
    created_at: Instant,
}

pub enum RelayRegistration {
    /// Delivered our `WaitingPeer` directly to the first peer's task, which now drives the tunnel.
    HandedToWaiter,
    /// We are the first peer for this UUID; retain `peer` and await the second peer on `rx`.
    Waiting {
        peer: WaitingPeer,
        rx: oneshot::Receiver<WaitingPeer>,
    },
    /// Server pending-relay table is full.
    CapacityExceeded,
}

#[derive(Clone, Debug, Serialize)]
pub struct MetricsSnapshot {
    pub registered_peers: usize,
    pub pending_signals: usize,
    pub waiting_relays: usize,
    pub active_tunnels: u64,
    pub total_tunnels: u64,
    pub bytes_forwarded: u64,
    pub signaling_requests: u64,
    pub auth_rejections: u64,
}

pub struct ServerMetrics {
    pub active_tunnels: AtomicU64,
    pub total_tunnels: AtomicU64,
    pub bytes_forwarded: AtomicU64,
    pub signaling_requests: AtomicU64,
    pub auth_rejections: AtomicU64,
}

impl Default for ServerMetrics {
    fn default() -> Self {
        Self {
            active_tunnels: AtomicU64::new(0),
            total_tunnels: AtomicU64::new(0),
            bytes_forwarded: AtomicU64::new(0),
            signaling_requests: AtomicU64::new(0),
            auth_rejections: AtomicU64::new(0),
        }
    }
}

pub struct ServerState {
    pub config: ServerConfig,
    pub metrics: ServerMetrics,
    peers: Mutex<HashMap<String, PeerRecord>>,
    pending_signals: Mutex<HashMap<String, PendingSignal>>,
    relay_waiters: Mutex<HashMap<String, RelayWaiter>>,
}

impl ServerState {
    pub fn new(config: ServerConfig) -> Self {
        Self {
            config,
            metrics: ServerMetrics::default(),
            peers: Mutex::new(HashMap::new()),
            pending_signals: Mutex::new(HashMap::new()),
            relay_waiters: Mutex::new(HashMap::new()),
        }
    }

    pub fn verify_access_key(&self, provided: &str) -> bool {
        let ok = verify_access_key_ct(self.config.access_key.as_deref(), provided);
        if !ok {
            self.metrics.auth_rejections.fetch_add(1, Ordering::Relaxed);
        }
        ok
    }

    /// Returns `true` if the server needs the peer to send `RegisterPk`.
    pub fn register_peer(&self, id: &str, udp_addr: SocketAddr) -> bool {
        if id.is_empty() || id.len() > MAX_PEER_ID_LEN {
            return true;
        }
        let now = Instant::now();
        let mut peers = self.peers.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(rec) = peers.get_mut(id) {
            if now.duration_since(rec.last_seen) <= self.config.peer_ttl && !rec.pk.is_empty() {
                rec.udp_addr = udp_addr;
                rec.last_seen = now;
                return false;
            }
        }
        true
    }

    pub fn register_pk(
        &self,
        id: String,
        uuid: Vec<u8>,
        pk: Vec<u8>,
        udp_addr: SocketAddr,
    ) -> RegisterPkResult {
        if id.is_empty() || id.len() > MAX_PEER_ID_LEN || uuid.is_empty() || pk.is_empty() {
            return RegisterPkResult::InvalidIdFormat;
        }
        let now = Instant::now();
        let mut peers = self.peers.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = peers.get(&id) {
            let still_fresh = now.duration_since(existing.last_seen) <= self.config.peer_ttl;
            if still_fresh && existing.uuid != uuid {
                return RegisterPkResult::IdExists;
            }
        } else if peers.len() >= self.config.max_peers {
            peers.retain(|_, r| now.duration_since(r.last_seen) <= self.config.peer_ttl);
            if peers.len() >= self.config.max_peers {
                return RegisterPkResult::ServerError;
            }
        }
        peers.insert(
            id,
            PeerRecord {
                uuid,
                pk,
                udp_addr,
                last_seen: now,
            },
        );
        RegisterPkResult::Ok
    }

    pub fn lookup_peer_udp(&self, id: &str) -> Option<SocketAddr> {
        let now = Instant::now();
        let peers = self.peers.lock().unwrap_or_else(|e| e.into_inner());
        peers
            .get(id)
            .filter(|r| now.duration_since(r.last_seen) <= self.config.peer_ttl)
            .map(|r| r.udp_addr)
    }

    /// Evicts a peer that failed to answer a forwarded `RequestRelay`, unless it has since
    /// re-registered from a different UDP address.
    pub fn evict_peer_if_unchanged(&self, id: &str, unresponsive_addr: SocketAddr) {
        let mut peers = self.peers.lock().unwrap_or_else(|e| e.into_inner());
        if peers
            .get(id)
            .is_some_and(|r| r.udp_addr == unresponsive_addr)
        {
            peers.remove(id);
        }
    }

    pub fn online_bitmask(&self, query_peers: &[String]) -> Vec<u8> {
        let now = Instant::now();
        let peers = self.peers.lock().unwrap_or_else(|e| e.into_inner());
        let mut states = vec![0u8; query_peers.len().div_ceil(8)];
        for (idx, id) in query_peers.iter().enumerate() {
            let online = peers
                .get(id)
                .is_some_and(|r| now.duration_since(r.last_seen) <= self.config.peer_ttl);
            if online {
                states[idx / 8] |= 1u8 << (7 - (idx % 8));
            }
        }
        states
    }

    pub fn register_pending_signal(
        &self,
        relay_uuid: String,
    ) -> Option<oneshot::Receiver<RelayResponse>> {
        let now = Instant::now();
        let mut pending = self
            .pending_signals
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if pending.len() >= self.config.max_pending_relays {
            pending.retain(|_, s| now.duration_since(s.created_at) <= self.config.signaling_timeout);
            if pending.len() >= self.config.max_pending_relays {
                return None;
            }
        }
        let (tx, rx) = oneshot::channel();
        pending.insert(
            relay_uuid,
            PendingSignal {
                tx,
                created_at: now,
            },
        );
        Some(rx)
    }

    pub fn cancel_pending_signal(&self, relay_uuid: &str) {
        let mut pending = self
            .pending_signals
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        pending.remove(relay_uuid);
    }

    pub fn deliver_signal_response(&self, resp: RelayResponse) -> bool {
        let entry = {
            let mut pending = self
                .pending_signals
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            pending.remove(&resp.uuid)
        };
        match entry {
            Some(s) => s.tx.send(resp).is_ok(),
            None => false,
        }
    }

    pub fn register_relay_peer(&self, relay_uuid: &str, mut peer: WaitingPeer) -> RelayRegistration {
        let now = Instant::now();
        let mut waiters = self.relay_waiters.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(waiter) = waiters.remove(relay_uuid) {
            if now.duration_since(waiter.created_at) <= self.config.pending_relay_ttl {
                match waiter.tx.send(peer) {
                    Ok(()) => return RelayRegistration::HandedToWaiter,
                    Err(returned) => {
                        peer = returned;
                    }
                }
            }
        }
        if waiters.len() >= self.config.max_pending_relays {
            waiters.retain(|_, w| now.duration_since(w.created_at) <= self.config.pending_relay_ttl);
            if waiters.len() >= self.config.max_pending_relays {
                return RelayRegistration::CapacityExceeded;
            }
        }
        let (tx, rx) = oneshot::channel();
        waiters.insert(
            relay_uuid.to_owned(),
            RelayWaiter {
                tx,
                created_at: now,
            },
        );
        RelayRegistration::Waiting { peer, rx }
    }

    pub fn cancel_relay_waiter(&self, relay_uuid: &str) {
        let mut waiters = self.relay_waiters.lock().unwrap_or_else(|e| e.into_inner());
        waiters.remove(relay_uuid);
    }

    pub fn sweep_expired(&self) {
        let now = Instant::now();
        {
            let mut peers = self.peers.lock().unwrap_or_else(|e| e.into_inner());
            peers.retain(|_, r| now.duration_since(r.last_seen) <= self.config.peer_ttl);
        }
        {
            let mut pending = self
                .pending_signals
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            pending.retain(|_, s| now.duration_since(s.created_at) <= self.config.signaling_timeout);
        }
        {
            let mut waiters = self.relay_waiters.lock().unwrap_or_else(|e| e.into_inner());
            waiters.retain(|_, w| now.duration_since(w.created_at) <= self.config.pending_relay_ttl);
        }
    }

    pub fn snapshot(&self) -> MetricsSnapshot {
        let registered_peers = self.peers.lock().unwrap_or_else(|e| e.into_inner()).len();
        let pending_signals = self
            .pending_signals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len();
        let waiting_relays = self
            .relay_waiters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len();
        MetricsSnapshot {
            registered_peers,
            pending_signals,
            waiting_relays,
            active_tunnels: self.metrics.active_tunnels.load(Ordering::Relaxed),
            total_tunnels: self.metrics.total_tunnels.load(Ordering::Relaxed),
            bytes_forwarded: self.metrics.bytes_forwarded.load(Ordering::Relaxed),
            signaling_requests: self.metrics.signaling_requests.load(Ordering::Relaxed),
            auth_rejections: self.metrics.auth_rejections.load(Ordering::Relaxed),
        }
    }
}

pub fn verify_access_key_ct(expected: Option<&str>, provided: &str) -> bool {
    let Some(expected) = expected.filter(|k| !k.is_empty()) else {
        return true;
    };
    let a = expected.as_bytes();
    let b = provided.as_bytes();
    let max_len = a.len().max(b.len());
    let mut diff = a.len() ^ b.len();
    for i in 0..max_len {
        let ba = a.get(i).copied().unwrap_or(0);
        let bb = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(ba ^ bb);
    }
    diff == 0
}
