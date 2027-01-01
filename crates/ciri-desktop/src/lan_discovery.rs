use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::net::UdpSocket;
use ciri_access::normalize_device_id;

/// UDP port used for Zireael LAN active probe & passive responder (`zireael-lan-v1`).
pub const LAN_DISCOVERY_PORT: u16 = 21198;
const LAN_MULTICAST_ADDR: Ipv4Addr = Ipv4Addr::new(239, 255, 77, 88);
const LAN_DISCOVERY_PROTO: &str = "zireael-lan-v1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredLanPeer {
    pub device_id: String,
    pub hostname: String,
    pub ip: String,
    pub listen_port: u16,
    pub os_kind: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum LanPacket {
    Probe {
        proto: String,
        sender_id: String,
    },
    Reply {
        proto: String,
        device_id: String,
        hostname: String,
        listen_port: u16,
        #[serde(default)]
        os_kind: String,
    },
}

fn encode_probe(sender_id: &str) -> Option<Vec<u8>> {
    serde_json::to_vec(&LanPacket::Probe {
        proto: LAN_DISCOVERY_PROTO.to_owned(),
        sender_id: normalize_device_id(sender_id),
    })
    .ok()
}

fn encode_reply(device_id: &str, hostname: &str, listen_port: u16) -> Option<Vec<u8>> {
    serde_json::to_vec(&LanPacket::Reply {
        proto: LAN_DISCOVERY_PROTO.to_owned(),
        device_id: normalize_device_id(device_id),
        hostname: hostname.chars().take(64).collect(),
        listen_port,
        os_kind: crate::os_icon::OsKind::current().as_str().to_owned(),
    })
    .ok()
}

fn parse_packet(bytes: &[u8]) -> Option<LanPacket> {
    let pkt: LanPacket = serde_json::from_slice(bytes).ok()?;
    let proto = match &pkt {
        LanPacket::Probe { proto, .. } | LanPacket::Reply { proto, .. } => proto.as_str(),
    };
    if proto != LAN_DISCOVERY_PROTO {
        return None;
    }
    Some(pkt)
}

/// Passive LAN discovery responder run alongside the host service.
/// Only replies when `discoverable` is `true`; stays completely silent when `false`.
pub async fn run_lan_responder(
    bind_addr: SocketAddr,
    device_id: String,
    hostname: String,
    listen_port: u16,
    discoverable: Arc<AtomicBool>,
) {
    let Ok(socket) = UdpSocket::bind(bind_addr).await else {
        return;
    };
    let _ = socket.set_broadcast(true);
    let _ = socket.join_multicast_v4(LAN_MULTICAST_ADDR, Ipv4Addr::UNSPECIFIED);
    for local_ip in detect_local_lan_ipv4s() {
        let _ = socket.join_multicast_v4(LAN_MULTICAST_ADDR, local_ip);
    }
    let my_id = normalize_device_id(&device_id);
    let mut buf = [0u8; 1024];

    loop {
        let Ok((len, src)) = socket.recv_from(&mut buf).await else {
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        if !discoverable.load(Ordering::Relaxed) {
            continue;
        }
        let Some(LanPacket::Probe { sender_id, .. }) = parse_packet(&buf[..len]) else {
            continue;
        };
        if !my_id.is_empty() && normalize_device_id(&sender_id) == my_id {
            continue;
        }
        if let Some(reply) = encode_reply(&my_id, &hostname, listen_port) {
            let _ = socket.send_to(&reply, src).await;
        }
    }
}

/// Actively broadcasts a lightweight LAN discovery probe across all detected local IPv4
/// interfaces (directed `/24` subnet broadcast + `255.255.255.255` + multicast) so multi-NIC,
/// Docker, and VPN hosts still discover peers on the real Wi-Fi/Ethernet LAN.
pub async fn probe_lan_peers(
    self_device_id: &str,
    target_addr: SocketAddr,
    timeout: Duration,
) -> Vec<DiscoveredLanPeer> {
    let my_id = normalize_device_id(self_device_id);
    let Some(probe) = encode_probe(&my_id) else {
        return Vec::new();
    };

    let sockets = open_probe_sockets(target_addr, &probe).await;
    if sockets.is_empty() {
        return Vec::new();
    }

    let deadline = tokio::time::Instant::now() + timeout;
    let mut peers: BTreeMap<String, DiscoveredLanPeer> = BTreeMap::new();
    let mut set = tokio::task::JoinSet::new();
    for socket in sockets {
        let my_id_c = my_id.clone();
        set.spawn(async move {
            let mut found = Vec::new();
            let mut buf = [0u8; 1024];
            loop {
                let now = tokio::time::Instant::now();
                if now >= deadline {
                    break;
                }
                let rem = deadline.saturating_duration_since(now);
                match tokio::time::timeout(rem, socket.recv_from(&mut buf)).await {
                    Ok(Ok((len, src))) => {
                        let Some(LanPacket::Reply {
                            device_id,
                            hostname,
                            listen_port,
                            os_kind,
                            ..
                        }) = parse_packet(&buf[..len])
                        else {
                            continue;
                        };
                        let norm_id = normalize_device_id(&device_id);
                        if norm_id.is_empty() || (!my_id_c.is_empty() && norm_id == my_id_c) {
                            continue;
                        }
                        let ip = src.ip().to_string();
                        found.push(DiscoveredLanPeer {
                            device_id: norm_id,
                            hostname: if hostname.trim().is_empty() {
                                ip.clone()
                            } else {
                                hostname
                            },
                            ip,
                            listen_port,
                            os_kind,
                        });
                    }
                    _ => break,
                }
            }
            found
        });
    }

    while let Some(res) = set.join_next().await {
        if let Ok(list) = res {
            for peer in list {
                let key = peer.device_id.clone();
                peers.entry(key).or_insert(peer);
            }
        }
    }

    peers.into_values().collect()
}

/// Fast targeted LAN probe for Happy-Eyeballs auto-routing: returns as soon as the specific
/// `target_device_id` replies with a valid direct listen port, without waiting for the full timeout.
pub async fn probe_lan_peer_by_id(
    self_device_id: &str,
    target_device_id: &str,
    target_addr: SocketAddr,
    timeout: Duration,
) -> Option<DiscoveredLanPeer> {
    let want = normalize_device_id(target_device_id);
    if want.is_empty() {
        return None;
    }
    let my_id = normalize_device_id(self_device_id);
    let probe = encode_probe(&my_id)?;
    let sockets = open_probe_sockets(target_addr, &probe).await;
    if sockets.is_empty() {
        return None;
    }

    let deadline = tokio::time::Instant::now() + timeout;
    let mut set = tokio::task::JoinSet::new();
    for socket in sockets {
        let want_c = want.clone();
        set.spawn(async move {
            let mut buf = [0u8; 1024];
            loop {
                let now = tokio::time::Instant::now();
                if now >= deadline {
                    return None;
                }
                let rem = deadline.saturating_duration_since(now);
                match tokio::time::timeout(rem, socket.recv_from(&mut buf)).await {
                    Ok(Ok((len, src))) => {
                        let Some(LanPacket::Reply {
                            device_id,
                            hostname,
                            listen_port,
                            os_kind,
                            ..
                        }) = parse_packet(&buf[..len])
                        else {
                            continue;
                        };
                        let norm_id = normalize_device_id(&device_id);
                        if listen_port > 0 && norm_id == want_c {
                            let ip = src.ip().to_string();
                            return Some(DiscoveredLanPeer {
                                device_id: norm_id,
                                hostname: if hostname.trim().is_empty() {
                                    ip.clone()
                                } else {
                                    hostname
                                },
                                ip,
                                listen_port,
                                os_kind,
                            });
                        }
                    }
                    _ => return None,
                }
            }
        });
    }

    while let Some(res) = set.join_next().await {
        if let Ok(Some(peer)) = res {
            set.abort_all();
            return Some(peer);
        }
    }
    None
}

fn detect_local_lan_ipv4s() -> Vec<Ipv4Addr> {
    let mut ips = std::collections::BTreeSet::new();
    let probes = [
        "10.0.0.1:80",
        "10.10.0.1:80",
        "192.168.0.1:80",
        "192.168.1.1:80",
        "192.168.31.1:80",
        "192.168.50.1:80",
        "172.16.0.1:80",
        "1.1.1.1:80",
        "223.5.5.5:80",
    ];
    for target in probes {
        if let Ok(s) = std::net::UdpSocket::bind("0.0.0.0:0") {
            if s.connect(target).is_ok() {
                if let Ok(SocketAddr::V4(v4)) = s.local_addr() {
                    let ip = *v4.ip();
                    if !ip.is_loopback() && !ip.is_unspecified() {
                        ips.insert(ip);
                    }
                }
            }
        }
    }
    ips.into_iter().collect()
}

async fn open_probe_sockets(target_addr: SocketAddr, probe: &[u8]) -> Vec<UdpSocket> {
    let mut out = Vec::new();

    // If caller passed a specific unicast target (e.g. unit test on 127.0.0.1:port), send directly.
    if let SocketAddr::V4(v4) = target_addr {
        if !v4.ip().is_broadcast() {
            if let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).await {
                let _ = sock.set_broadcast(true);
                if sock.send_to(probe, target_addr).await.is_ok() {
                    out.push(sock);
                }
            }
            return out;
        }
    }

    let port = target_addr.port();
    let multicast_dst = SocketAddr::V4(SocketAddrV4::new(LAN_MULTICAST_ADDR, port));

    // Bind one probe socket per active local IPv4 interface so broadcasts & multicast exit
    // the real Wi-Fi/Ethernet NIC instead of getting swallowed by VPN/Docker default routes.
    for local_ip in detect_local_lan_ipv4s() {
        let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(local_ip, 0)).await else {
            continue;
        };
        let _ = sock.set_broadcast(true);
        let oct = local_ip.octets();
        let directed_brd = SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::new(oct[0], oct[1], oct[2], 255),
            port,
        ));
        let sent_dir = sock.send_to(probe, directed_brd).await.is_ok();
        let sent_brd = sock.send_to(probe, target_addr).await.is_ok();
        let sent_mcast = sock.send_to(probe, multicast_dst).await.is_ok();
        if sent_dir || sent_brd || sent_mcast {
            out.push(sock);
        }
    }

    // Fallback default-route socket if no specific local IPv4 was detected.
    if out.is_empty() {
        if let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).await {
            let _ = sock.set_broadcast(true);
            let _ = sock.send_to(probe, target_addr).await;
            let _ = sock.send_to(probe, multicast_dst).await;
            out.push(sock);
        }
    }

    out
}

pub fn default_broadcast_target() -> SocketAddr {
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, LAN_DISCOVERY_PORT))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn responder_replies_when_discoverable_and_stays_silent_when_disabled() {
        let probe_sock = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
        let port = probe_sock.local_addr().expect("addr").port();
        drop(probe_sock);

        let bind_addr: SocketAddr = format!("127.0.0.1:{port}").parse().expect("parse");
        let discoverable = Arc::new(AtomicBool::new(true));
        let task = tokio::spawn(run_lan_responder(
            bind_addr,
            "111222333".into(),
            "studio-host".into(),
            21199,
            discoverable.clone(),
        ));
        tokio::time::sleep(Duration::from_millis(40)).await;

        let found = probe_lan_peers("999888777", bind_addr, Duration::from_millis(250)).await;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].device_id, "111222333");
        assert_eq!(found[0].hostname, "studio-host");
        assert_eq!(found[0].ip, "127.0.0.1");
        assert_eq!(found[0].listen_port, 21199);

        // Disabling passive discovery silences responder immediately without restart.
        discoverable.store(false, Ordering::Relaxed);
        let found_disabled =
            probe_lan_peers("999888777", bind_addr, Duration::from_millis(180)).await;
        assert!(found_disabled.is_empty());

        task.abort();
    }

    #[test]
    fn rejects_unknown_protocol_packets() {
        let bad = br#"{"proto":"other-v1","kind":"probe","sender_id":"123"}"#;
        assert!(parse_packet(bad).is_none());
    }
}
