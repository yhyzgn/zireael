use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub bind_ip: IpAddr,
    pub rendezvous_port: u16,
    pub relay_port: u16,
    pub advertise_relay: Option<String>,
    pub access_key: Option<String>,
    pub peer_ttl: Duration,
    pub pending_relay_ttl: Duration,
    pub signaling_timeout: Duration,
    pub max_peers: usize,
    pub max_pending_relays: usize,
    pub relay_buf_bytes: usize,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind_ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            rendezvous_port: 21116,
            relay_port: 21117,
            advertise_relay: None,
            access_key: None,
            peer_ttl: Duration::from_secs(90),
            pending_relay_ttl: Duration::from_secs(30),
            signaling_timeout: Duration::from_secs(10),
            max_peers: 100_000,
            max_pending_relays: 4_096,
            relay_buf_bytes: 256 * 1024,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct BoundAddrs {
    pub online_addr: SocketAddr,
    pub rendezvous_addr: SocketAddr,
    pub relay_addr: SocketAddr,
}
