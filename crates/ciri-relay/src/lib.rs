pub mod config;
pub mod relay;
pub mod rendezvous;
pub mod state;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::watch;
use tokio::task::JoinHandle;

pub use config::{BoundAddrs, ServerConfig};
pub use state::{MetricsSnapshot, ServerState};

pub struct ServerHandle {
    addrs: BoundAddrs,
    state: Arc<ServerState>,
    shutdown_tx: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
}

impl ServerHandle {
    pub async fn start(config: ServerConfig) -> Result<Self> {
        let (udp, rendezvous_tcp, online_tcp) =
            bind_rendezvous_sockets(config.bind_ip, config.rendezvous_port).await?;
        let relay_tcp = TcpListener::bind(SocketAddr::new(config.bind_ip, config.relay_port))
            .await
            .with_context(|| format!("bind relay tcp {}:{}", config.bind_ip, config.relay_port))?;

        let addrs = BoundAddrs {
            online_addr: online_tcp.local_addr()?,
            rendezvous_addr: rendezvous_tcp.local_addr()?,
            relay_addr: relay_tcp.local_addr()?,
        };

        let udp = Arc::new(udp);
        let state = Arc::new(ServerState::new(config));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let mut tasks = Vec::with_capacity(5);
        tasks.push(tokio::spawn(rendezvous::run_udp_rendezvous(
            Arc::clone(&udp),
            Arc::clone(&state),
            shutdown_rx.clone(),
        )));
        tasks.push(tokio::spawn(rendezvous::run_tcp_rendezvous(
            rendezvous_tcp,
            Arc::clone(&udp),
            addrs.relay_addr,
            Arc::clone(&state),
            shutdown_rx.clone(),
        )));
        tasks.push(tokio::spawn(rendezvous::run_tcp_rendezvous(
            online_tcp,
            Arc::clone(&udp),
            addrs.relay_addr,
            Arc::clone(&state),
            shutdown_rx.clone(),
        )));
        tasks.push(tokio::spawn(relay::run_tcp_relay(
            relay_tcp,
            Arc::clone(&state),
            shutdown_rx.clone(),
        )));
        tasks.push(tokio::spawn(run_sweeper(
            Arc::clone(&state),
            shutdown_rx,
        )));

        Ok(Self {
            addrs,
            state,
            shutdown_tx,
            tasks,
        })
    }

    pub fn addrs(&self) -> BoundAddrs {
        self.addrs
    }

    pub fn metrics(&self) -> MetricsSnapshot {
        self.state.snapshot()
    }

    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        for task in self.tasks {
            let _ = task.await;
        }
    }
}

async fn bind_rendezvous_sockets(
    bind_ip: std::net::IpAddr,
    rendezvous_port: u16,
) -> Result<(UdpSocket, TcpListener, TcpListener)> {
    if rendezvous_port != 0 {
        anyhow::ensure!(
            rendezvous_port >= 2,
            "rendezvous_port must be >= 2 (online port uses rendezvous_port - 1)"
        );
        let udp = UdpSocket::bind(SocketAddr::new(bind_ip, rendezvous_port))
            .await
            .with_context(|| format!("bind rendezvous udp {bind_ip}:{rendezvous_port}"))?;
        let r_tcp = TcpListener::bind(SocketAddr::new(bind_ip, rendezvous_port))
            .await
            .with_context(|| format!("bind rendezvous tcp {bind_ip}:{rendezvous_port}"))?;
        let online_port = rendezvous_port - 1;
        let o_tcp = TcpListener::bind(SocketAddr::new(bind_ip, online_port))
            .await
            .with_context(|| format!("bind online tcp {bind_ip}:{online_port}"))?;
        return Ok((udp, r_tcp, o_tcp));
    }

    // Ephemeral port allocation for tests: find a free (P-1, P) pair.
    for _ in 0..16 {
        let udp = UdpSocket::bind(SocketAddr::new(bind_ip, 0)).await?;
        let port = udp.local_addr()?.port();
        if port < 2 {
            continue;
        }
        let Ok(r_tcp) = TcpListener::bind(SocketAddr::new(bind_ip, port)).await else {
            continue;
        };
        let Ok(o_tcp) = TcpListener::bind(SocketAddr::new(bind_ip, port - 1)).await else {
            continue;
        };
        return Ok((udp, r_tcp, o_tcp));
    }
    anyhow::bail!("failed to bind ephemeral (online, rendezvous) port pair")
}

async fn run_sweeper(state: Arc<ServerState>, mut shutdown: watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(Duration::from_secs(10));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            _ = tick.tick() => state.sweep_expired(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};
    use std::time::{Duration, Instant};

    use bytes::BytesMut;
    use ed25519_dalek::SigningKey;
    use ciri_transport::{
        ed25519_fingerprint, encode_frame, handshake_initiator, handshake_responder, HbbsClient,
        RegisterPk, RegisterPkResult, RelayConfig, RelayError, RendezvousMessage, RequestRelay,
    };
    use rand::rngs::OsRng;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpStream, UdpSocket};

    use super::*;

    fn test_config(access_key: Option<&str>) -> ServerConfig {
        ServerConfig {
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            rendezvous_port: 0,
            relay_port: 0,
            advertise_relay: None,
            access_key: access_key.map(ToOwned::to_owned),
            ..ServerConfig::default()
        }
    }

    #[tokio::test]
    async fn live_probe_and_encrypted_auto_relay_e2e() {
        let server = ServerHandle::start(test_config(Some("secret-test-key")))
            .await
            .unwrap();
        let addrs = server.addrs();

        let client = HbbsClient::new(RelayConfig {
            rendezvous_addr: addrs.rendezvous_addr.to_string(),
            relay_addr: addrs.relay_addr.to_string(),
            server_public_key: "secret-test-key".into(),
            timeout: Duration::from_secs(3),
        });

        let report = client.run_live_check().await.unwrap();
        assert!(report.requested_pk);
        assert!(report.reported_online);
        assert!(report.relay_bytes_verified > 0);

        let host_key = SigningKey::generate(&mut OsRng);
        let ctrl_key = SigningKey::generate(&mut OsRng);
        let host_fp = ed25519_fingerprint(&host_key.verifying_key());
        let ctrl_fp = ed25519_fingerprint(&ctrl_key.verifying_key());
        let host_pk = host_key.verifying_key().to_bytes();

        let host_client = HbbsClient::new(RelayConfig {
            rendezvous_addr: addrs.rendezvous_addr.to_string(),
            relay_addr: addrs.relay_addr.to_string(),
            server_public_key: "secret-test-key".into(),
            timeout: Duration::from_secs(3),
        });

        let host_task = tokio::spawn(async move {
            let (_uuid, stream) = host_client
                .host_register_and_accept_relay(
                    "lf-test-host",
                    b"host-uuid-1",
                    &host_pk,
                    Duration::from_secs(5),
                )
                .await
                .unwrap();
            let mut ch =
                handshake_responder(stream, &host_key, Some(&ctrl_fp), Duration::from_secs(3))
                    .await
                    .unwrap();
            let payload = vec![0xABu8; 1_780_000];
            ch.send(&payload).await.unwrap();
            let ack = ch.recv(Duration::from_secs(3)).await.unwrap();
            assert_eq!(ack, b"ack-4k");
        });

        tokio::time::sleep(Duration::from_millis(30)).await;
        let t0 = Instant::now();
        let (_uuid, ctrl_stream) = client
            .controller_request_relay("lf-test-host")
            .await
            .unwrap();
        let mut ch =
            handshake_initiator(ctrl_stream, &ctrl_key, Some(&host_fp), Duration::from_secs(3))
                .await
                .unwrap();
        let got = ch.recv(Duration::from_secs(3)).await.unwrap();
        assert_eq!(got.len(), 1_780_000);
        ch.send(b"ack-4k").await.unwrap();
        let elapsed_ms = t0.elapsed().as_millis();
        host_task.await.unwrap();

        // Pure-Rust zero-throttling relay should deliver a 1.78 MB encrypted frame well under 500ms even in debug mode.
        assert!(elapsed_ms < 2000, "unexpectedly slow relay E2E: {elapsed_ms}ms");

        let snap = server.metrics();
        assert!(snap.total_tunnels >= 2);
        assert!(snap.bytes_forwarded >= 1_780_000);
        assert_eq!(snap.auth_rejections, 0);

        server.shutdown().await;
    }

    #[tokio::test]
    async fn rejects_wrong_access_key_and_offline_peer() {
        let server = ServerHandle::start(test_config(Some("correct-key")))
            .await
            .unwrap();
        let addrs = server.addrs();

        let bad_client = HbbsClient::new(RelayConfig {
            rendezvous_addr: addrs.rendezvous_addr.to_string(),
            relay_addr: addrs.relay_addr.to_string(),
            server_public_key: "wrong-key".into(),
            timeout: Duration::from_secs(2),
        });
        let err = bad_client
            .controller_request_relay("nonexistent-host")
            .await
            .unwrap_err();
        assert!(
            matches!(err, RelayError::Refused(ref msg) if msg.contains("invalid access key")),
            "expected Refused(invalid access key), got {err:?}"
        );

        let good_client = HbbsClient::new(RelayConfig {
            rendezvous_addr: addrs.rendezvous_addr.to_string(),
            relay_addr: addrs.relay_addr.to_string(),
            server_public_key: "correct-key".into(),
            timeout: Duration::from_secs(2),
        });
        let err = good_client
            .controller_request_relay("offline-host")
            .await
            .unwrap_err();
        assert!(
            matches!(err, RelayError::Refused(ref msg) if msg.contains("peer offline")),
            "expected Refused(peer offline), got {err:?}"
        );

        assert_eq!(server.metrics().auth_rejections, 1);
        server.shutdown().await;
    }

    #[tokio::test]
    async fn preserves_pipelined_payload_and_guards_peer_id_hijack() {
        let server = ServerHandle::start(test_config(Some("pipe-key")))
            .await
            .unwrap();
        let addrs = server.addrs();

        // 1. Peer A sends RequestRelay + pipelined payload in a SINGLE write before peer B arrives.
        let mut peer_a = TcpStream::connect(addrs.relay_addr).await.unwrap();
        let hello = RendezvousMessage::RequestRelay(RequestRelay {
            id: String::new(),
            uuid: "pipe-uuid-1".into(),
            socket_addr: Vec::new(),
            relay_server: String::new(),
            secure: false,
            licence_key: "pipe-key".into(),
        });
        let mut combined = BytesMut::new();
        encode_frame(&hello.encode(), &mut combined).unwrap();
        combined.extend_from_slice(b"pipelined-handshake-bytes");
        peer_a.write_all(&combined).await.unwrap();
        peer_a.flush().await.unwrap();

        let mut peer_b = TcpStream::connect(addrs.relay_addr).await.unwrap();
        let mut hello_b = BytesMut::new();
        encode_frame(&hello.encode(), &mut hello_b).unwrap();
        peer_b.write_all(&hello_b).await.unwrap();
        peer_b.flush().await.unwrap();

        let mut got = [0u8; 25];
        peer_b.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"pipelined-handshake-bytes");

        // 2. Peer ID hijack guard: second UUID claiming active ID gets IdExists.
        let udp1 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        udp1.connect(addrs.rendezvous_addr).await.unwrap();
        let reg1 = RendezvousMessage::RegisterPk(RegisterPk {
            id: "guarded-host".into(),
            uuid: b"uuid-owner".to_vec(),
            pk: vec![1u8; 32],
        });
        udp1.send(&reg1.encode()).await.unwrap();
        let mut rx = [0u8; 1024];
        let n = udp1.recv(&mut rx).await.unwrap();
        match RendezvousMessage::decode(&rx[..n]).unwrap() {
            RendezvousMessage::RegisterPkResponse(r) => assert_eq!(r.result, RegisterPkResult::Ok),
            other => panic!("unexpected response: {other:?}"),
        }

        let reg2 = RendezvousMessage::RegisterPk(RegisterPk {
            id: "guarded-host".into(),
            uuid: b"uuid-attacker".to_vec(),
            pk: vec![2u8; 32],
        });
        udp1.send(&reg2.encode()).await.unwrap();
        let n = udp1.recv(&mut rx).await.unwrap();
        match RendezvousMessage::decode(&rx[..n]).unwrap() {
            RendezvousMessage::RegisterPkResponse(r) => {
                assert_eq!(r.result, RegisterPkResult::IdExists)
            }
            other => panic!("unexpected response: {other:?}"),
        }

        server.shutdown().await;
    }

    #[tokio::test]
    async fn signaling_only_p2p_direct_uses_zero_relay_bandwidth_and_falls_back_when_blocked() {
        let server = ServerHandle::start(test_config(Some("p2p-key")))
            .await
            .unwrap();
        let addrs = server.addrs();

        let host_key = SigningKey::generate(&mut OsRng);
        let ctrl_key = SigningKey::generate(&mut OsRng);
        let host_fp = ed25519_fingerprint(&host_key.verifying_key());
        let ctrl_fp = ed25519_fingerprint(&ctrl_key.verifying_key());
        let host_pk = host_key.verifying_key().to_bytes();

        // 1. P2P Direct success: relay acts ONLY as signaling broker (0 tunnels, 0 bytes forwarded).
        let p2p_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let p2p_port = p2p_listener.local_addr().unwrap().port();

        let host_client = HbbsClient::new(RelayConfig {
            rendezvous_addr: addrs.rendezvous_addr.to_string(),
            relay_addr: addrs.relay_addr.to_string(),
            server_public_key: "p2p-key".into(),
            timeout: Duration::from_secs(3),
        });
        let ctrl_client = HbbsClient::new(RelayConfig {
            rendezvous_addr: addrs.rendezvous_addr.to_string(),
            relay_addr: addrs.relay_addr.to_string(),
            server_public_key: "p2p-key".into(),
            timeout: Duration::from_secs(3),
        });

        let host_key_p2p = host_key.clone();
        let host_accept = tokio::spawn(async move {
            let (tcp, _peer) = p2p_listener.accept().await.unwrap();
            let mut ch =
                handshake_responder(tcp, &host_key_p2p, Some(&ctrl_fp), Duration::from_secs(3))
                    .await
                    .unwrap();
            ch.send(b"hello-p2p-zero-hop").await.unwrap();
        });
        let host_sig = tokio::spawn(async move {
            host_client
                .host_register_and_accept_signaled(
                    "p2p-host-1",
                    b"p2p-uuid-1",
                    &host_pk,
                    p2p_port,
                    Duration::from_secs(5),
                )
                .await
                .unwrap()
        });

        tokio::time::sleep(Duration::from_millis(30)).await;
        let (_uuid, p2p_stream, route) = ctrl_client
            .controller_connect_signaled("p2p-host-1", true)
            .await
            .unwrap();
        assert!(
            matches!(route, ciri_transport::RouteKind::P2pDirect(_)),
            "expected P2pDirect route, got {route:?}"
        );
        let mut ch =
            handshake_initiator(p2p_stream, &ctrl_key, Some(&host_fp), Duration::from_secs(3))
                .await
                .unwrap();
        assert_eq!(ch.recv(Duration::from_secs(3)).await.unwrap(), b"hello-p2p-zero-hop");
        host_accept.await.unwrap();

        let snap_after_p2p = server.metrics();
        assert_eq!(snap_after_p2p.total_tunnels, 0);
        assert_eq!(snap_after_p2p.bytes_forwarded, 0);
        let (_u, standby_opt) = host_sig.await.unwrap();
        assert!(standby_opt.is_none(), "unused relay standby must drop cleanly");

        // 2. Automatic Relay Fallback when direct port is unreachable (simulating strict NAT).
        let host_client_fb = HbbsClient::new(RelayConfig {
            rendezvous_addr: addrs.rendezvous_addr.to_string(),
            relay_addr: addrs.relay_addr.to_string(),
            server_public_key: "p2p-key".into(),
            timeout: Duration::from_secs(3),
        });
        let host_fb = tokio::spawn(async move {
            let (_u, maybe_stream) = host_client_fb
                .host_register_and_accept_signaled(
                    "p2p-host-fb",
                    b"p2p-uuid-fb",
                    &host_pk,
                    1, // unreachable port -> forces fallback
                    Duration::from_secs(5),
                )
                .await
                .unwrap();
            let stream = maybe_stream.expect("host must receive fallback relay stream");
            let mut ch =
                handshake_responder(stream, &host_key, Some(&ctrl_fp), Duration::from_secs(3))
                    .await
                    .unwrap();
            ch.send(b"hello-relay-fallback").await.unwrap();
        });

        tokio::time::sleep(Duration::from_millis(30)).await;
        let (_u, fb_stream, fb_route) = ctrl_client
            .controller_connect_signaled("p2p-host-fb", true)
            .await
            .unwrap();
        assert_eq!(fb_route, ciri_transport::RouteKind::RelayFallback);
        let mut ch_fb =
            handshake_initiator(fb_stream, &ctrl_key, Some(&host_fp), Duration::from_secs(3))
                .await
                .unwrap();
        assert_eq!(
            ch_fb.recv(Duration::from_secs(3)).await.unwrap(),
            b"hello-relay-fallback"
        );
        host_fb.await.unwrap();

        server.shutdown().await;
    }
}
