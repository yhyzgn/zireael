use std::time::{Duration, Instant};

use bytes::BytesMut;
use ed25519_dalek::SigningKey;
use rand::rngs::OsRng;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::time::timeout;
use uuid::Uuid;

use crate::bytes_codec::{decode_frame, encode_frame, FrameError, MAX_FRAME_LENGTH};
use crate::proto::{
    OnlineRequest, ProtoError, RegisterPeer, RegisterPk, RegisterPkResult, RelayResponse,
    RendezvousMessage, RequestRelay,
};

#[derive(Debug, Error)]
pub enum RelayError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("frame error: {0}")]
    Frame(#[from] FrameError),
    #[error("proto error: {0}")]
    Proto(#[from] ProtoError),
    #[error("timeout waiting for {0}")]
    Timeout(&'static str),
    #[error("unexpected response from hbbs")]
    UnexpectedResponse,
    #[error("relay refused by server: {0}")]
    Refused(String),
    #[error("register_pk rejected: {0:?}")]
    RegisterPkRejected(RegisterPkResult),
    #[error("relay echo mismatch")]
    RelayEchoMismatch,
}

#[derive(Clone, Debug)]
pub struct RelayConfig {
    pub rendezvous_addr: String,
    pub relay_addr: String,
    pub server_public_key: String,
    pub timeout: Duration,
}

#[derive(Clone, Debug)]
pub struct RelayProbeReport {
    pub device_id: String,
    pub register_peer_ms: u128,
    pub requested_pk: bool,
    pub register_pk_result: Option<RegisterPkResult>,
    pub online_check_ms: u128,
    pub reported_online: bool,
    pub relay_roundtrip_ms: u128,
    pub relay_bytes_verified: usize,
}

pub struct HbbsClient {
    config: RelayConfig,
}

impl HbbsClient {
    pub fn new(config: RelayConfig) -> Self {
        Self { config }
    }

    pub async fn run_live_check(&self) -> Result<RelayProbeReport, RelayError> {
        let device_id = format!("zr{}", (rand::random::<u32>() % 900_000_000) + 100_000_000);
        let device_uuid = Uuid::new_v4().as_bytes().to_vec();
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = signing_key.verifying_key().to_bytes().to_vec();

        let udp = UdpSocket::bind("0.0.0.0:0").await?;
        udp.connect(&self.config.rendezvous_addr).await?;

        let t0 = Instant::now();
        let reg = RendezvousMessage::RegisterPeer(RegisterPeer {
            id: device_id.clone(),
            serial: 0,
        });
        udp.send(&reg.encode()).await?;
        let mut rx = vec![0u8; 4096];
        let n = timeout(self.config.timeout, udp.recv(&mut rx))
            .await
            .map_err(|_| RelayError::Timeout("RegisterPeerResponse"))??;
        let register_peer_ms = t0.elapsed().as_millis();

        let requested_pk = match RendezvousMessage::decode(&rx[..n])? {
            RendezvousMessage::RegisterPeerResponse(r) => r.request_pk,
            _ => return Err(RelayError::UnexpectedResponse),
        };

        let mut register_pk_result = None;
        if requested_pk {
            let reg_pk = RendezvousMessage::RegisterPk(RegisterPk {
                id: device_id.clone(),
                uuid: device_uuid,
                pk,
            });
            udp.send(&reg_pk.encode()).await?;
            let n = timeout(self.config.timeout, udp.recv(&mut rx))
                .await
                .map_err(|_| RelayError::Timeout("RegisterPkResponse"))??;
            match RendezvousMessage::decode(&rx[..n])? {
                RendezvousMessage::RegisterPkResponse(r) => {
                    if r.result != RegisterPkResult::Ok {
                        return Err(RelayError::RegisterPkRejected(r.result));
                    }
                    register_pk_result = Some(r.result);
                }
                _ => return Err(RelayError::UnexpectedResponse),
            }
        }

        // Check online state over TCP against hbbs NAT-test / online port (rendezvous port - 1, e.g. 21115).
        let online_addr = online_port_addr(&self.config.rendezvous_addr)?;
        let t_online = Instant::now();
        let mut tcp = timeout(self.config.timeout, TcpStream::connect(&online_addr))
            .await
            .map_err(|_| RelayError::Timeout("hbbs online tcp connect"))??;
        let _ = tcp.set_nodelay(true);
        let online_req = RendezvousMessage::OnlineRequest(OnlineRequest {
            id: device_id.clone(),
            peers: vec![device_id.clone()],
        });
        let mut out = BytesMut::new();
        encode_frame(&online_req.encode(), &mut out)?;
        tcp.write_all(&out).await?;
        let resp_bytes = read_one_frame(&mut tcp, self.config.timeout).await?;
        let online_check_ms = t_online.elapsed().as_millis();
        let reported_online = match RendezvousMessage::decode(&resp_bytes)? {
            RendezvousMessage::OnlineResponse(r) => {
                r.states.first().is_some_and(|b| (b & 0x80) != 0)
            }
            _ => return Err(RelayError::UnexpectedResponse),
        };

        // Open two independent peers to hbbr using a shared UUID and verify bidirectional forwarding.
        let (relay_uuid, mut peer_a, mut peer_b) = self.open_relay_pair().await?;
        let t_relay = Instant::now();

        let probe_payload = format!("zireael-relay-probe:{relay_uuid}").into_bytes();
        peer_a.write_all(&probe_payload).await?;
        peer_a.flush().await?;
        let mut got = vec![0u8; probe_payload.len()];
        timeout(self.config.timeout, peer_b.read_exact(&mut got))
            .await
            .map_err(|_| RelayError::Timeout("hbbr forward"))??;
        if got != probe_payload {
            return Err(RelayError::RelayEchoMismatch);
        }
        let relay_roundtrip_ms = t_relay.elapsed().as_millis();

        Ok(RelayProbeReport {
            device_id,
            register_peer_ms,
            requested_pk,
            register_pk_result,
            online_check_ms,
            reported_online,
            relay_roundtrip_ms,
            relay_bytes_verified: probe_payload.len(),
        })
    }

    /// Queries the online/offline state of `peer_ids` in a single TCP roundtrip against the
    /// rendezvous server's online port (`rendezvous_port - 1`, e.g. `21115`).
    pub async fn query_online_status(
        &self,
        self_id: &str,
        peer_ids: &[String],
    ) -> Result<Vec<bool>, RelayError> {
        if peer_ids.is_empty() {
            return Ok(Vec::new());
        }
        let online_addr = online_port_addr(&self.config.rendezvous_addr)?;
        let mut tcp = timeout(self.config.timeout, TcpStream::connect(&online_addr))
            .await
            .map_err(|_| RelayError::Timeout("online tcp connect"))??;
        let _ = tcp.set_nodelay(true);
        let online_req = RendezvousMessage::OnlineRequest(OnlineRequest {
            id: self_id.to_owned(),
            peers: peer_ids.to_vec(),
        });
        let mut out = BytesMut::new();
        encode_frame(&online_req.encode(), &mut out)?;
        tcp.write_all(&out).await?;
        tcp.flush().await?;
        let resp_bytes = read_one_frame(&mut tcp, self.config.timeout).await?;
        let states = match RendezvousMessage::decode(&resp_bytes)? {
            RendezvousMessage::OnlineResponse(r) => r.states,
            _ => return Err(RelayError::UnexpectedResponse),
        };
        let mut result = Vec::with_capacity(peer_ids.len());
        for idx in 0..peer_ids.len() {
            let bit = states
                .get(idx / 8)
                .is_some_and(|b| (b & (1u8 << (7 - (idx % 8)))) != 0);
            result.push(bit);
        }
        Ok(result)
    }

    pub async fn open_relay_pair(&self) -> Result<(String, TcpStream, TcpStream), RelayError> {
        let relay_uuid = Uuid::new_v4().to_string();
        let peer_a = self.join_hbbr(&relay_uuid).await?;
        // Upstream hbbr 1.1.16 discards pipelined payload bytes that arrive before pairing completes.
        tokio::time::sleep(Duration::from_millis(15)).await;
        let peer_b = self.join_hbbr(&relay_uuid).await?;
        tokio::time::sleep(Duration::from_millis(15)).await;
        Ok((relay_uuid, peer_a, peer_b))
    }

    /// Registers a host device ID with hbbs over UDP, sends periodic keepalive heartbeats so NAT
    /// mappings and server presence stay fresh, and waits for an incoming RequestRelay.
    /// Replies to hbbs with RelayResponse over TCP, then joins hbbr and returns the paired stream.
    pub async fn host_register_and_accept_relay(
        &self,
        host_id: &str,
        device_uuid: &[u8],
        host_pk: &[u8],
        wait_for_peer: Duration,
    ) -> Result<(String, TcpStream), RelayError> {
        let udp = UdpSocket::bind("0.0.0.0:0").await?;
        udp.connect(&self.config.rendezvous_addr).await?;
        let mut rx = vec![0u8; 4096];

        let reg = RendezvousMessage::RegisterPeer(RegisterPeer {
            id: host_id.to_owned(),
            serial: 0,
        });
        let reg_wire = reg.encode();
        let reg_pk_wire = RendezvousMessage::RegisterPk(RegisterPk {
            id: host_id.to_owned(),
            uuid: device_uuid.to_vec(),
            pk: host_pk.to_vec(),
        })
        .encode();

        udp.send(&reg_wire).await?;
        let n = timeout(self.config.timeout, udp.recv(&mut rx))
            .await
            .map_err(|_| RelayError::Timeout("RegisterPeerResponse"))??;
        let requested_pk = match RendezvousMessage::decode(&rx[..n])? {
            RendezvousMessage::RegisterPeerResponse(r) => r.request_pk,
            _ => return Err(RelayError::UnexpectedResponse),
        };
        if requested_pk {
            udp.send(&reg_pk_wire).await?;
            let n = timeout(self.config.timeout, udp.recv(&mut rx))
                .await
                .map_err(|_| RelayError::Timeout("RegisterPkResponse"))??;
            match RendezvousMessage::decode(&rx[..n])? {
                RendezvousMessage::RegisterPkResponse(r) if r.result == RegisterPkResult::Ok => {}
                RendezvousMessage::RegisterPkResponse(r) => {
                    return Err(RelayError::RegisterPkRejected(r.result));
                }
                _ => return Err(RelayError::UnexpectedResponse),
            }
        }

        // Wait for hbbs to forward a RequestRelay from a controller while keeping UDP registration alive.
        // A zero `wait_for_peer` waits indefinitely until a peer arrives or the task is cancelled.
        let deadline = if wait_for_peer.is_zero() {
            None
        } else {
            Some(tokio::time::Instant::now() + wait_for_peer)
        };
        let mut keepalive = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(20),
            Duration::from_secs(20),
        );
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        let rr = loop {
            let sleep_fut = async {
                match deadline {
                    Some(d) => tokio::time::sleep_until(d).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::pin!(sleep_fut);
            tokio::select! {
                _ = &mut sleep_fut => {
                    return Err(RelayError::Timeout("incoming RequestRelay"));
                }
                _ = keepalive.tick() => {
                    let _ = udp.send(&reg_wire).await;
                }
                recv = udp.recv(&mut rx) => {
                    let n = recv?;
                    match RendezvousMessage::decode(&rx[..n]) {
                        Ok(RendezvousMessage::RequestRelay(req)) => break req,
                        Ok(RendezvousMessage::RegisterPeerResponse(r)) => {
                            // If the rendezvous server restarted and evicted our state, re-register PK automatically.
                            if r.request_pk {
                                let _ = udp.send(&reg_pk_wire).await;
                            }
                        }
                        Ok(_) | Err(_) => continue,
                    }
                }
            }
        };

        let relay_addr = if rr.relay_server.is_empty() {
            self.config.relay_addr.clone()
        } else {
            rr.relay_server
        };
        let mut hbbs_tcp = timeout(
            self.config.timeout,
            TcpStream::connect(&self.config.rendezvous_addr),
        )
        .await
        .map_err(|_| RelayError::Timeout("hbbs RelayResponse connect"))??;
        let _ = hbbs_tcp.set_nodelay(true);
        let reply = RendezvousMessage::RelayResponse(RelayResponse {
            socket_addr: rr.socket_addr,
            uuid: rr.uuid.clone(),
            relay_server: relay_addr.clone(),
            id: host_id.to_owned(),
            refuse_reason: String::new(),
        });
        let mut out = BytesMut::new();
        encode_frame(&reply.encode(), &mut out)?;
        hbbs_tcp.write_all(&out).await?;
        hbbs_tcp.flush().await?;
        drop(hbbs_tcp);

        let relay_stream = self.join_hbbr_at(&relay_addr, &rr.uuid).await?;
        Ok((rr.uuid, relay_stream))
    }

    /// Signaling-assisted host accept that optionally advertises an ephemeral direct P2P TCP port
    /// via `RelayResponse.socket_addr` (zero breaking changes).
    ///
    /// When `p2p_direct_port > 0`, the controller attempts a direct P2P connection first.
    /// This method keeps a short standby relay join and peeks for incoming handshake bytes:
    /// - If the controller falls back to relay, returns `Ok((uuid, Some(relay_stream)))`.
    /// - If the controller connects directly via P2P, drops the unused relay socket cleanly and
    ///   returns `Ok((uuid, None))` so no phantom relay session is ever emitted.
    pub async fn host_register_and_accept_signaled(
        &self,
        host_id: &str,
        device_uuid: &[u8],
        host_pk: &[u8],
        p2p_direct_port: u16,
        wait_for_peer: Duration,
    ) -> Result<(String, Option<TcpStream>), RelayError> {
        let udp = UdpSocket::bind("0.0.0.0:0").await?;
        udp.connect(&self.config.rendezvous_addr).await?;
        let mut rx = vec![0u8; 4096];

        let reg = RendezvousMessage::RegisterPeer(RegisterPeer {
            id: host_id.to_owned(),
            serial: 0,
        });
        let reg_wire = reg.encode();
        let reg_pk_wire = RendezvousMessage::RegisterPk(RegisterPk {
            id: host_id.to_owned(),
            uuid: device_uuid.to_vec(),
            pk: host_pk.to_vec(),
        })
        .encode();

        udp.send(&reg_wire).await?;
        let n = timeout(self.config.timeout, udp.recv(&mut rx))
            .await
            .map_err(|_| RelayError::Timeout("RegisterPeerResponse"))??;
        let requested_pk = match RendezvousMessage::decode(&rx[..n])? {
            RendezvousMessage::RegisterPeerResponse(r) => r.request_pk,
            _ => return Err(RelayError::UnexpectedResponse),
        };
        if requested_pk {
            udp.send(&reg_pk_wire).await?;
            let n = timeout(self.config.timeout, udp.recv(&mut rx))
                .await
                .map_err(|_| RelayError::Timeout("RegisterPkResponse"))??;
            match RendezvousMessage::decode(&rx[..n])? {
                RendezvousMessage::RegisterPkResponse(r) if r.result == RegisterPkResult::Ok => {}
                RendezvousMessage::RegisterPkResponse(r) => {
                    return Err(RelayError::RegisterPkRejected(r.result));
                }
                _ => return Err(RelayError::UnexpectedResponse),
            }
        }

        let deadline = if wait_for_peer.is_zero() {
            None
        } else {
            Some(tokio::time::Instant::now() + wait_for_peer)
        };
        let mut keepalive = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(20),
            Duration::from_secs(20),
        );
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        let rr = loop {
            let sleep_fut = async {
                match deadline {
                    Some(d) => tokio::time::sleep_until(d).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::pin!(sleep_fut);
            tokio::select! {
                _ = &mut sleep_fut => {
                    return Err(RelayError::Timeout("incoming RequestRelay"));
                }
                _ = keepalive.tick() => {
                    let _ = udp.send(&reg_wire).await;
                }
                recv = udp.recv(&mut rx) => {
                    let n = recv?;
                    match RendezvousMessage::decode(&rx[..n]) {
                        Ok(RendezvousMessage::RequestRelay(req)) => break req,
                        Ok(RendezvousMessage::RegisterPeerResponse(r)) => {
                            if r.request_pk {
                                let _ = udp.send(&reg_pk_wire).await;
                            }
                        }
                        Ok(_) | Err(_) => continue,
                    }
                }
            }
        };

        let relay_addr = if rr.relay_server.is_empty() {
            self.config.relay_addr.clone()
        } else {
            rr.relay_server
        };
        let p2p_payload = if p2p_direct_port > 0 {
            let addrs = crate::p2p::detect_local_candidate_addrs(
                &self.config.rendezvous_addr,
                p2p_direct_port,
            );
            crate::p2p::encode_p2p_candidates(&addrs)
        } else {
            rr.socket_addr
        };

        let mut hbbs_tcp = timeout(
            self.config.timeout,
            TcpStream::connect(&self.config.rendezvous_addr),
        )
        .await
        .map_err(|_| RelayError::Timeout("signaling RelayResponse connect"))??;
        let _ = hbbs_tcp.set_nodelay(true);
        let reply = RendezvousMessage::RelayResponse(RelayResponse {
            socket_addr: p2p_payload,
            uuid: rr.uuid.clone(),
            relay_server: relay_addr.clone(),
            id: host_id.to_owned(),
            refuse_reason: String::new(),
        });
        let mut out = BytesMut::new();
        encode_frame(&reply.encode(), &mut out)?;
        hbbs_tcp.write_all(&out).await?;
        hbbs_tcp.flush().await?;
        drop(hbbs_tcp);

        let relay_stream = self.join_hbbr_at(&relay_addr, &rr.uuid).await?;
        if p2p_direct_port == 0 {
            return Ok((rr.uuid, Some(relay_stream)));
        }

        // Wait briefly to see whether the controller fell back to the relay tunnel.
        // If P2P direct succeeded, the controller never joins the relay and `peek` times out cleanly.
        let mut probe = [0u8; 1];
        match timeout(Duration::from_millis(2500), relay_stream.peek(&mut probe)).await {
            Ok(Ok(n)) if n > 0 => Ok((rr.uuid, Some(relay_stream))),
            _ => Ok((rr.uuid, None)),
        }
    }

    /// Signaling-assisted controller connect: uses the server purely as a signaling broker when
    /// `prefer_p2p` is enabled, racing all host direct candidate addresses (local + observed public IP)
    /// and seamlessly falling back to the self-hosted relay if direct traversal is blocked.
    pub async fn controller_connect_signaled(
        &self,
        peer_id: &str,
        prefer_p2p: bool,
    ) -> Result<(String, TcpStream, crate::p2p::RouteKind), RelayError> {
        let relay_uuid = Uuid::new_v4().to_string();
        let mut hbbs_tcp = timeout(
            self.config.timeout,
            TcpStream::connect(&self.config.rendezvous_addr),
        )
        .await
        .map_err(|_| RelayError::Timeout("signaling RequestRelay connect"))??;
        let _ = hbbs_tcp.set_nodelay(true);
        let req = RendezvousMessage::RequestRelay(RequestRelay {
            id: peer_id.to_owned(),
            uuid: relay_uuid.clone(),
            socket_addr: Vec::new(),
            relay_server: self.config.relay_addr.clone(),
            secure: true,
            licence_key: self.config.server_public_key.clone(),
        });
        let mut out = BytesMut::new();
        encode_frame(&req.encode(), &mut out)?;
        hbbs_tcp.write_all(&out).await?;
        hbbs_tcp.flush().await?;

        let resp_bytes = read_one_frame(&mut hbbs_tcp, self.config.timeout).await?;
        let resp = match RendezvousMessage::decode(&resp_bytes)? {
            RendezvousMessage::RelayResponse(r) => r,
            _ => return Err(RelayError::UnexpectedResponse),
        };
        if !resp.refuse_reason.is_empty() {
            return Err(RelayError::Refused(resp.refuse_reason));
        }

        if prefer_p2p {
            let candidates = crate::p2p::parse_p2p_candidates(&resp.socket_addr);
            if let Some((direct_tcp, addr)) =
                crate::p2p::race_p2p_direct_connect(&candidates, Duration::from_millis(650)).await
            {
                return Ok((
                    resp.uuid,
                    direct_tcp,
                    crate::p2p::RouteKind::P2pDirect(addr),
                ));
            }
        }

        let relay_addr = if resp.relay_server.is_empty() {
            self.config.relay_addr.clone()
        } else {
            resp.relay_server
        };
        tokio::time::sleep(Duration::from_millis(15)).await;
        let relay_stream = self.join_hbbr_at(&relay_addr, &resp.uuid).await?;
        let route = if prefer_p2p {
            crate::p2p::RouteKind::RelayFallback
        } else {
            crate::p2p::RouteKind::RelayOnly
        };
        Ok((resp.uuid, relay_stream, route))
    }

    /// Requests a relay session to `peer_id` through hbbs (zero manual UUID needed).
    pub async fn controller_request_relay(
        &self,
        peer_id: &str,
    ) -> Result<(String, TcpStream), RelayError> {
        let relay_uuid = Uuid::new_v4().to_string();
        let mut hbbs_tcp = timeout(
            self.config.timeout,
            TcpStream::connect(&self.config.rendezvous_addr),
        )
        .await
        .map_err(|_| RelayError::Timeout("hbbs RequestRelay connect"))??;
        let _ = hbbs_tcp.set_nodelay(true);
        let req = RendezvousMessage::RequestRelay(RequestRelay {
            id: peer_id.to_owned(),
            uuid: relay_uuid.clone(),
            socket_addr: Vec::new(),
            relay_server: self.config.relay_addr.clone(),
            secure: true,
            licence_key: self.config.server_public_key.clone(),
        });
        let mut out = BytesMut::new();
        encode_frame(&req.encode(), &mut out)?;
        hbbs_tcp.write_all(&out).await?;
        hbbs_tcp.flush().await?;

        let resp_bytes = read_one_frame(&mut hbbs_tcp, self.config.timeout).await?;
        let resp = match RendezvousMessage::decode(&resp_bytes)? {
            RendezvousMessage::RelayResponse(r) => r,
            _ => return Err(RelayError::UnexpectedResponse),
        };
        if !resp.refuse_reason.is_empty() {
            return Err(RelayError::Refused(resp.refuse_reason));
        }
        let relay_addr = if resp.relay_server.is_empty() {
            self.config.relay_addr.clone()
        } else {
            resp.relay_server
        };
        // Upstream hbbr 1.1.16 can drop initial handshake bytes if controller writes before host
        // completes join_hbbr_at; a brief stagger preserves 100% 1.1.16 interoperability.
        tokio::time::sleep(Duration::from_millis(15)).await;
        let relay_stream = self.join_hbbr_at(&relay_addr, &resp.uuid).await?;
        Ok((resp.uuid, relay_stream))
    }

    pub async fn join_hbbr_public(&self, relay_uuid: &str) -> Result<TcpStream, RelayError> {
        self.join_hbbr(relay_uuid).await
    }

    async fn join_hbbr(&self, relay_uuid: &str) -> Result<TcpStream, RelayError> {
        self.join_hbbr_at(&self.config.relay_addr, relay_uuid).await
    }

    async fn join_hbbr_at(
        &self,
        relay_addr: &str,
        relay_uuid: &str,
    ) -> Result<TcpStream, RelayError> {
        let mut stream = timeout(self.config.timeout, TcpStream::connect(relay_addr))
            .await
            .map_err(|_| RelayError::Timeout("hbbr tcp connect"))??;
        let _ = stream.set_nodelay(true);
        let msg = RendezvousMessage::RequestRelay(RequestRelay {
            id: String::new(),
            uuid: relay_uuid.to_owned(),
            socket_addr: Vec::new(),
            relay_server: String::new(),
            secure: false,
            licence_key: self.config.server_public_key.clone(),
        });
        let mut out = BytesMut::new();
        encode_frame(&msg.encode(), &mut out)?;
        stream.write_all(&out).await?;
        stream.flush().await?;
        Ok(stream)
    }
}

fn online_port_addr(rendezvous_addr: &str) -> Result<String, RelayError> {
    let (host, port_str) = rendezvous_addr
        .rsplit_once(':')
        .ok_or(RelayError::UnexpectedResponse)?;
    let port: u16 = port_str
        .parse()
        .map_err(|_| RelayError::UnexpectedResponse)?;
    if port == 0 {
        return Err(RelayError::UnexpectedResponse);
    }
    Ok(format!("{host}:{}", port - 1))
}

async fn read_one_frame(stream: &mut TcpStream, dur: Duration) -> Result<Vec<u8>, RelayError> {
    let mut buf = BytesMut::new();
    let mut tmp = [0u8; 4096];
    timeout(dur, async {
        loop {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                return Err(RelayError::UnexpectedResponse);
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(frame) = decode_frame(&mut buf, MAX_FRAME_LENGTH)? {
                return Ok(frame);
            }
        }
    })
    .await
    .map_err(|_| RelayError::Timeout("hbbs tcp frame"))?
}
