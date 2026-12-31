use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use bytes::BytesMut;
use ciri_transport::{
    decode_frame, encode_frame, OnlineResponse, RegisterPeerResponse, RegisterPkResponse,
    RelayResponse, RendezvousMessage, RequestRelay,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::watch;
use tokio::time::timeout;

use crate::state::ServerState;

const MAX_SIGNALING_FRAME_BYTES: usize = 64 * 1024;
const TCP_READ_TIMEOUT: Duration = Duration::from_secs(5);

pub async fn run_udp_rendezvous(
    udp: Arc<UdpSocket>,
    state: Arc<ServerState>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut buf = vec![0u8; 4096];
    loop {
        let recv_res = tokio::select! {
            _ = shutdown.changed() => break,
            res = udp.recv_from(&mut buf) => res,
        };
        let (n, src) = match recv_res {
            Ok(pair) => pair,
            Err(_) => continue,
        };
        let Ok(msg) = RendezvousMessage::decode(&buf[..n]) else {
            continue;
        };
        match msg {
            RendezvousMessage::RegisterPeer(req) => {
                let request_pk = state.register_peer(&req.id, src);
                let reply = RendezvousMessage::RegisterPeerResponse(RegisterPeerResponse {
                    request_pk,
                })
                .encode();
                let _ = udp.send_to(&reply, src).await;
            }
            RendezvousMessage::RegisterPk(req) => {
                let result = state.register_pk(req.id, req.uuid, req.pk, src);
                let reply = RendezvousMessage::RegisterPkResponse(RegisterPkResponse {
                    result,
                    keep_alive: 20_000,
                })
                .encode();
                let _ = udp.send_to(&reply, src).await;
            }
            _ => {}
        }
    }
}

pub async fn run_tcp_rendezvous(
    listener: TcpListener,
    udp: Arc<UdpSocket>,
    default_relay_addr: SocketAddr,
    state: Arc<ServerState>,
    mut shutdown: watch::Receiver<bool>,
) {
    loop {
        let accept_res = tokio::select! {
            _ = shutdown.changed() => break,
            res = listener.accept() => res,
        };
        let (stream, peer_addr) = match accept_res {
            Ok(pair) => pair,
            Err(_) => continue,
        };
        let _ = stream.set_nodelay(true);
        let udp_c = Arc::clone(&udp);
        let state_c = Arc::clone(&state);
        tokio::spawn(async move {
            handle_tcp_signaling(stream, peer_addr, udp_c, default_relay_addr, state_c).await;
        });
    }
}

async fn handle_tcp_signaling(
    mut stream: TcpStream,
    peer_addr: SocketAddr,
    udp: Arc<UdpSocket>,
    default_relay_addr: SocketAddr,
    state: Arc<ServerState>,
) {
    let Some(frame) = read_one_signaling_frame(&mut stream).await else {
        return;
    };
    let Ok(msg) = RendezvousMessage::decode(&frame) else {
        return;
    };

    match msg {
        RendezvousMessage::OnlineRequest(req) => {
            let states = state.online_bitmask(&req.peers);
            let resp = RendezvousMessage::OnlineResponse(OnlineResponse { states });
            let _ = write_one_signaling_frame(&mut stream, &resp.encode()).await;
        }
        RendezvousMessage::RelayResponse(resp) => {
            let _ = state.deliver_signal_response(resp);
        }
        RendezvousMessage::RequestRelay(req) => {
            state
                .metrics
                .signaling_requests
                .fetch_add(1, Ordering::Relaxed);
            let resp = process_request_relay(req, peer_addr, &udp, default_relay_addr, &state).await;
            let _ = write_one_signaling_frame(
                &mut stream,
                &RendezvousMessage::RelayResponse(resp).encode(),
            )
            .await;
        }
        _ => {}
    }
}

async fn process_request_relay(
    req: RequestRelay,
    controller_addr: SocketAddr,
    udp: &UdpSocket,
    default_relay_addr: SocketAddr,
    state: &ServerState,
) -> RelayResponse {
    if !state.verify_access_key(&req.licence_key) {
        return refused_response(&req.id, &req.uuid, "invalid access key");
    }
    if req.id.is_empty() || req.uuid.is_empty() {
        return refused_response(&req.id, &req.uuid, "missing peer id or relay uuid");
    }
    let Some(host_udp_addr) = state.lookup_peer_udp(&req.id) else {
        return refused_response(&req.id, &req.uuid, "peer offline");
    };

    let effective_relay = state
        .config
        .advertise_relay
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            if !req.relay_server.is_empty() {
                req.relay_server.clone()
            } else {
                default_relay_addr.to_string()
            }
        });

    let Some(rx) = state.register_pending_signal(req.uuid.clone()) else {
        return refused_response(&req.id, &req.uuid, "signaling busy");
    };

    let forwarded = RendezvousMessage::RequestRelay(RequestRelay {
        id: req.id.clone(),
        uuid: req.uuid.clone(),
        socket_addr: controller_addr.to_string().into_bytes(),
        relay_server: effective_relay.clone(),
        secure: req.secure,
        licence_key: String::new(),
    })
    .encode();

    if udp.send_to(&forwarded, host_udp_addr).await.is_err() {
        state.cancel_pending_signal(&req.uuid);
        return refused_response(&req.id, &req.uuid, "failed to reach peer");
    }

    match timeout(state.config.signaling_timeout, rx).await {
        Ok(Ok(mut host_resp)) => {
            if host_resp.relay_server.is_empty() {
                host_resp.relay_server = effective_relay;
            }
            if host_resp.uuid.is_empty() {
                host_resp.uuid = req.uuid;
            }
            if !host_resp.socket_addr.is_empty() {
                host_resp.socket_addr = ciri_transport::append_observed_public_ip(
                    &host_resp.socket_addr,
                    host_udp_addr.ip(),
                );
            }
            host_resp
        }
        _ => {
            state.cancel_pending_signal(&req.uuid);
            state.evict_peer_if_unchanged(&req.id, host_udp_addr);
            refused_response(&req.id, &req.uuid, "peer did not respond in time")
        }
    }
}

fn refused_response(id: &str, uuid: &str, reason: &str) -> RelayResponse {
    RelayResponse {
        socket_addr: Vec::new(),
        uuid: uuid.to_owned(),
        relay_server: String::new(),
        id: id.to_owned(),
        refuse_reason: reason.to_owned(),
    }
}

async fn read_one_signaling_frame(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let mut buf = BytesMut::with_capacity(1024);
    let mut tmp = [0u8; 4096];
    timeout(TCP_READ_TIMEOUT, async {
        loop {
            let n = stream.read(&mut tmp).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&tmp[..n]);
            match decode_frame(&mut buf, MAX_SIGNALING_FRAME_BYTES) {
                Ok(Some(frame)) => return Some(frame),
                Ok(None) => continue,
                Err(_) => return None,
            }
        }
    })
    .await
    .ok()
    .flatten()
}

async fn write_one_signaling_frame(stream: &mut TcpStream, payload: &[u8]) -> std::io::Result<()> {
    let mut out = BytesMut::with_capacity(payload.len() + 4);
    if encode_frame(payload, &mut out).is_err() {
        return Ok(());
    }
    stream.write_all(&out).await?;
    stream.flush().await
}
