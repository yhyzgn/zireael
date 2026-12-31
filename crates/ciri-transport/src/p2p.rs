use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr, UdpSocket as StdUdpSocket};
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio::time::timeout;

const P2P_PREFIX: &str = "zrp2p:";
const MAX_CANDIDATES: usize = 8;

/// Describes which transport path won during signaling-assisted connection setup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteKind {
    /// Connected peer-to-peer directly (0 relay hops, 0 relay bandwidth).
    P2pDirect(SocketAddr),
    /// Attempted P2P direct first, then seamlessly fell back to the self-hosted relay.
    RelayFallback,
    /// Configured to connect directly via the self-hosted relay without P2P probing.
    RelayOnly,
}

impl RouteKind {
    pub fn display_label(&self) -> String {
        match self {
            Self::P2pDirect(addr) => format!("P2P 直连 ({})", addr.ip()),
            Self::RelayFallback => "自建中继 (P2P回落)".into(),
            Self::RelayOnly => "自建中继".into(),
        }
    }
}

/// Encodes up to `MAX_CANDIDATES` P2P candidate `SocketAddr`s into `RelayResponse.socket_addr`.
pub fn encode_p2p_candidates(addrs: &[SocketAddr]) -> Vec<u8> {
    if addrs.is_empty() {
        return Vec::new();
    }
    let mut seen = BTreeSet::new();
    let mut parts = Vec::new();
    for &addr in addrs {
        if addr.port() == 0 || addr.ip().is_unspecified() {
            continue;
        }
        if seen.insert(addr) {
            parts.push(addr.to_string());
            if parts.len() >= MAX_CANDIDATES {
                break;
            }
        }
    }
    if parts.is_empty() {
        return Vec::new();
    }
    format!("{P2P_PREFIX}{}", parts.join(",")).into_bytes()
}

/// Parses P2P candidate `SocketAddr`s from `RelayResponse.socket_addr`.
/// Returns an empty list for legacy/non-P2P payloads (100% backward-compatible).
pub fn parse_p2p_candidates(raw: &[u8]) -> Vec<SocketAddr> {
    let Ok(text) = std::str::from_utf8(raw) else {
        return Vec::new();
    };
    let Some(body) = text.strip_prefix(P2P_PREFIX) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for token in body.split(',') {
        let trimmed = token.trim();
        if let Ok(addr) = trimmed.parse::<SocketAddr>() {
            if addr.port() != 0 && !addr.ip().is_unspecified() && seen.insert(addr) {
                out.push(addr);
                if out.len() >= MAX_CANDIDATES {
                    break;
                }
            }
        }
    }
    out
}

/// Used by the signaling server: if `raw` carries `zrp2p:` candidates with a direct port,
/// appends the server-observed public IP of the host (`observed_ip:direct_port`) so cross-NAT
/// and cross-subnet controllers can reach the host directly without LAN broadcast.
pub fn append_observed_public_ip(raw: &[u8], observed_ip: IpAddr) -> Vec<u8> {
    if observed_ip.is_unspecified() {
        return raw.to_vec();
    }
    let mut candidates = parse_p2p_candidates(raw);
    let Some(first) = candidates.first().copied() else {
        return raw.to_vec();
    };
    let observed_addr = SocketAddr::new(observed_ip, first.port());
    if !candidates.contains(&observed_addr) {
        candidates.push(observed_addr);
    }
    encode_p2p_candidates(&candidates)
}

/// Cross-platform pure-Rust local candidate IP discovery via OS routing table probes
/// (never transmits any packets; works on Linux, Windows, and macOS with zero `unsafe`).
pub fn detect_local_candidate_addrs(rendezvous_addr: &str, listen_port: u16) -> Vec<SocketAddr> {
    if listen_port == 0 {
        return Vec::new();
    }
    let mut ips = BTreeSet::new();
    let probes = [rendezvous_addr, "1.1.1.1:80", "192.168.0.1:80", "10.0.0.1:80"];
    for target in probes {
        if target.trim().is_empty() {
            continue;
        }
        if let Ok(sock) = StdUdpSocket::bind("0.0.0.0:0") {
            if sock.connect(target).is_ok() {
                if let Ok(local) = sock.local_addr() {
                    let ip = local.ip();
                    if !ip.is_unspecified() {
                        ips.insert(ip);
                    }
                }
            }
        }
    }
    ips.into_iter()
        .map(|ip| SocketAddr::new(ip, listen_port))
        .collect()
}

/// Concurrently dials all P2P candidate addresses (Happy-Eyeballs) and returns the first
/// connected `TcpStream` (with `TCP_NODELAY = true`) within `connect_timeout`.
pub async fn race_p2p_direct_connect(
    candidates: &[SocketAddr],
    connect_timeout: Duration,
) -> Option<(TcpStream, SocketAddr)> {
    if candidates.is_empty() {
        return None;
    }
    let mut set = JoinSet::new();
    for &addr in candidates {
        set.spawn(async move {
            let stream = timeout(connect_timeout, TcpStream::connect(addr))
                .await
                .ok()?
                .ok()?;
            let _ = stream.set_nodelay(true);
            Some((stream, addr))
        });
    }
    while let Some(res) = set.join_next().await {
        if let Ok(Some(pair)) = res {
            set.abort_all();
            return Some(pair);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;
    use tokio::net::TcpListener;

    #[test]
    fn encodes_parses_and_appends_observed_public_ip() {
        let local: SocketAddr = "10.10.0.89:45123".parse().unwrap();
        let encoded = encode_p2p_candidates(&[local]);
        assert_eq!(parse_p2p_candidates(&encoded), vec![local]);

        let with_pub =
            append_observed_public_ip(&encoded, IpAddr::V4(Ipv4Addr::new(203, 0, 113, 42)));
        let parsed = parse_p2p_candidates(&with_pub);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0], local);
        assert_eq!(parsed[1], "203.0.113.42:45123".parse::<SocketAddr>().unwrap());

        // Legacy non-P2P bytes remain untouched and parse to empty.
        assert!(parse_p2p_candidates(b"127.0.0.1:50000").is_empty());
        assert_eq!(
            append_observed_public_ip(b"127.0.0.1:50000", IpAddr::V4(Ipv4Addr::LOCALHOST)),
            b"127.0.0.1:50000"
        );
    }

    #[tokio::test]
    async fn race_p2p_direct_connect_picks_reachable_candidate() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let good_addr = listener.local_addr().unwrap();
        let accept_task = tokio::spawn(async move { listener.accept().await });

        // Include an unreachable port alongside the real listener.
        let bad_addr: SocketAddr = "127.0.0.1:1".parse().unwrap();
        let got = race_p2p_direct_connect(&[bad_addr, good_addr], Duration::from_millis(500)).await;
        let (_stream, won) = got.expect("should connect to good candidate");
        assert_eq!(won, good_addr);
        let _ = accept_task.await;
    }
}
