use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::BytesMut;
use ciri_transport::{decode_frame, RendezvousMessage};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{ReadHalf, WriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::time::timeout;

use crate::state::{RelayRegistration, ServerState, WaitingPeer};

const MAX_RELAY_HELLO_BYTES: usize = 4096;
const RELAY_HELLO_TIMEOUT: Duration = Duration::from_secs(5);

pub async fn run_tcp_relay(
    listener: TcpListener,
    state: Arc<ServerState>,
    mut shutdown: watch::Receiver<bool>,
) {
    loop {
        let accept_res = tokio::select! {
            _ = shutdown.changed() => break,
            res = listener.accept() => res,
        };
        let (stream, _) = match accept_res {
            Ok(pair) => pair,
            Err(_) => continue,
        };
        let _ = stream.set_nodelay(true);
        let state_c = Arc::clone(&state);
        tokio::spawn(async move {
            handle_relay_connection(stream, state_c).await;
        });
    }
}

async fn handle_relay_connection(mut stream: TcpStream, state: Arc<ServerState>) {
    let Some((frame, leftover)) = read_relay_hello(&mut stream).await else {
        return;
    };
    let Ok(RendezvousMessage::RequestRelay(req)) = RendezvousMessage::decode(&frame) else {
        return;
    };
    if req.uuid.is_empty() || req.uuid.len() > 128 {
        return;
    }
    if !state.verify_access_key(&req.licence_key) {
        return;
    }

    let uuid = req.uuid;
    let peer_a = WaitingPeer { stream, leftover };
    match state.register_relay_peer(&uuid, peer_a) {
        RelayRegistration::HandedToWaiter => {}
        RelayRegistration::CapacityExceeded => {}
        RelayRegistration::Waiting {
            peer: mut peer_a,
            rx,
        } => {
            let Ok(Ok(mut peer_b)) = timeout(state.config.pending_relay_ttl, rx).await else {
                state.cancel_relay_waiter(&uuid);
                return;
            };
            bridge_peers(&mut peer_a, &mut peer_b, &state).await;
        }
    }
}

async fn bridge_peers(peer_a: &mut WaitingPeer, peer_b: &mut WaitingPeer, state: &ServerState) {
    state.metrics.active_tunnels.fetch_add(1, Ordering::Relaxed);
    state.metrics.total_tunnels.fetch_add(1, Ordering::Relaxed);

    let preflight_ok = async {
        if !peer_a.leftover.is_empty() {
            peer_b.stream.write_all(&peer_a.leftover).await?;
            state
                .metrics
                .bytes_forwarded
                .fetch_add(peer_a.leftover.len() as u64, Ordering::Relaxed);
            peer_a.leftover.clear();
        }
        if !peer_b.leftover.is_empty() {
            peer_a.stream.write_all(&peer_b.leftover).await?;
            state
                .metrics
                .bytes_forwarded
                .fetch_add(peer_b.leftover.len() as u64, Ordering::Relaxed);
            peer_b.leftover.clear();
        }
        Ok::<(), std::io::Error>(())
    }
    .await
    .is_ok();

    if preflight_ok {
        let buf_bytes = state.config.relay_buf_bytes.max(16 * 1024);
        let (a_read, a_write) = peer_a.stream.split();
        let (b_read, b_write) = peer_b.stream.split();
        let _ = tokio::try_join!(
            pump_half(a_read, b_write, buf_bytes, &state.metrics.bytes_forwarded),
            pump_half(b_read, a_write, buf_bytes, &state.metrics.bytes_forwarded),
        );
    }

    state.metrics.active_tunnels.fetch_sub(1, Ordering::Relaxed);
}

async fn pump_half(
    mut src: ReadHalf<'_>,
    mut dst: WriteHalf<'_>,
    buf_bytes: usize,
    counter: &AtomicU64,
) -> std::io::Result<()> {
    let mut buf = vec![0u8; buf_bytes];
    loop {
        let n = src.read(&mut buf).await?;
        if n == 0 {
            let _ = dst.shutdown().await;
            return Ok(());
        }
        dst.write_all(&buf[..n]).await?;
        counter.fetch_add(n as u64, Ordering::Relaxed);
    }
}

/// Reads the initial `RequestRelay` frame and preserves any already-pipelined payload bytes that
/// arrived in the same TCP segment so zero-sleep clients never lose handshake bytes.
async fn read_relay_hello(stream: &mut TcpStream) -> Option<(Vec<u8>, BytesMut)> {
    let mut buf = BytesMut::with_capacity(1024);
    let mut tmp = [0u8; 4096];
    timeout(RELAY_HELLO_TIMEOUT, async {
        loop {
            let n = stream.read(&mut tmp).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&tmp[..n]);
            match decode_frame(&mut buf, MAX_RELAY_HELLO_BYTES) {
                Ok(Some(frame)) => return Some((frame, buf)),
                Ok(None) => continue,
                Err(_) => return None,
            }
        }
    })
    .await
    .ok()
    .flatten()
}
