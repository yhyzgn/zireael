use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use ciri_media::SessionMessage;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

const TUNNEL_CHUNK_BYTES: usize = 32 * 1024;
const MAX_ACTIVE_TUNNELS: usize = 32;

/// Validates that a host-side port-forward target stays strictly on loopback (`127.0.0.1` / `localhost` / `::1`)
/// to prevent remote SSRF pivoting into arbitrary external networks.
pub fn is_safe_loopback_target(host: &str) -> bool {
    let h = host.trim();
    h.eq_ignore_ascii_case("localhost") || h == "127.0.0.1" || h == "::1"
}

struct ActiveStream {
    write_tx: mpsc::UnboundedSender<Vec<u8>>,
    task: tokio::task::JoinHandle<()>,
}

/// Host-side multiplexed TCP tunnel manager (fail-closed unless `allow_port_forward == true`).
pub struct HostTunnelManager {
    out_tx: mpsc::UnboundedSender<SessionMessage>,
    tunnels: HashMap<u32, ActiveStream>,
}

impl HostTunnelManager {
    pub fn new(out_tx: mpsc::UnboundedSender<SessionMessage>) -> Self {
        Self {
            out_tx,
            tunnels: HashMap::new(),
        }
    }

    pub fn open(&mut self, tunnel_id: u32, target_host: String, target_port: u16, allowed: bool) {
        if !allowed {
            let _ = self.out_tx.send(SessionMessage::TunnelOpened {
                tunnel_id,
                ok: false,
                error: "被控端策略未开启加密端口转发权限".into(),
            });
            return;
        }
        if target_port == 0 || !is_safe_loopback_target(&target_host) {
            let _ = self.out_tx.send(SessionMessage::TunnelOpened {
                tunnel_id,
                ok: false,
                error: "出于安全限制，仅允许转发目标本机回环地址 (127.0.0.1 / localhost)".into(),
            });
            return;
        }
        if self.tunnels.len() >= MAX_ACTIVE_TUNNELS {
            let _ = self.out_tx.send(SessionMessage::TunnelOpened {
                tunnel_id,
                ok: false,
                error: format!("已达到并发端口转发连接上限 ({MAX_ACTIVE_TUNNELS})"),
            });
            return;
        }

        let (write_tx, mut write_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let out_tx = self.out_tx.clone();
        let addr = format!("{target_host}:{target_port}");
        let task = tokio::spawn(async move {
            let tcp = match TcpStream::connect(&addr).await {
                Ok(s) => {
                    let _ = s.set_nodelay(true);
                    let _ = out_tx.send(SessionMessage::TunnelOpened {
                        tunnel_id,
                        ok: true,
                        error: String::new(),
                    });
                    s
                }
                Err(err) => {
                    let _ = out_tx.send(SessionMessage::TunnelOpened {
                        tunnel_id,
                        ok: false,
                        error: format!("连接目标端口 {addr} 失败: {err}"),
                    });
                    return;
                }
            };

            let (mut reader, mut writer) = tcp.into_split();
            let out_read = out_tx.clone();
            let read_task = tokio::spawn(async move {
                let mut buf = vec![0u8; TUNNEL_CHUNK_BYTES];
                loop {
                    match reader.read(&mut buf).await {
                        Ok(0) => {
                            let _ = out_read.send(SessionMessage::TunnelClose {
                                tunnel_id,
                                reason: "remote target eof".into(),
                            });
                            break;
                        }
                        Ok(n) => {
                            if out_read
                                .send(SessionMessage::TunnelData {
                                    tunnel_id,
                                    data: buf[..n].to_vec(),
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                        Err(err) => {
                            let _ = out_read.send(SessionMessage::TunnelClose {
                                tunnel_id,
                                reason: format!("read err: {err}"),
                            });
                            break;
                        }
                    }
                }
            });

            while let Some(chunk) = write_rx.recv().await {
                if writer.write_all(&chunk).await.is_err() {
                    break;
                }
            }
            let _ = writer.shutdown().await;
            read_task.abort();
        });

        self.tunnels
            .insert(tunnel_id, ActiveStream { write_tx, task });
    }

    pub fn write_data(&self, tunnel_id: u32, data: Vec<u8>) {
        if let Some(t) = self.tunnels.get(&tunnel_id) {
            let _ = t.write_tx.send(data);
        }
    }

    pub fn close(&mut self, tunnel_id: u32) {
        // Removing drops `write_tx`, letting the writer task drain buffered chunks and
        // cleanly half-close the TCP socket instead of truncating in-flight data.
        let _ = self.tunnels.remove(&tunnel_id);
    }

    pub fn close_all(&mut self) {
        for (_, t) in self.tunnels.drain() {
            t.task.abort();
        }
    }
}

impl Drop for HostTunnelManager {
    fn drop(&mut self) {
        self.close_all();
    }
}

/// Controller-side local port-forwarding (`-L 127.0.0.1:<local_port> -> remote 127.0.0.1:<remote_port>`).
pub struct ControllerTunnelManager {
    out_tx: mpsc::UnboundedSender<SessionMessage>,
    next_id: Arc<AtomicU32>,
    listeners: HashMap<u16, tokio::task::JoinHandle<()>>,
    streams: Arc<std::sync::Mutex<HashMap<u32, ActiveStream>>>,
}

impl ControllerTunnelManager {
    pub fn new(out_tx: mpsc::UnboundedSender<SessionMessage>) -> Self {
        Self {
            out_tx,
            next_id: Arc::new(AtomicU32::new(1)),
            listeners: HashMap::new(),
            streams: Arc::new(std::sync::Mutex::new(HashMap::new())),
        }
    }

    pub async fn start_forward(
        &mut self,
        local_port: u16,
        remote_host: String,
        remote_port: u16,
    ) -> Result<u16> {
        if remote_port == 0 {
            bail!("远端端口必须大于 0");
        }
        if local_port != 0 && self.listeners.contains_key(&local_port) {
            bail!("本地端口 {local_port} 已在转发中");
        }
        let listener = TcpListener::bind(("127.0.0.1", local_port))
            .await
            .with_context(|| format!("监听本地端口 127.0.0.1:{local_port} 失败"))?;
        let bound_port = listener.local_addr()?.port();

        let out_tx = self.out_tx.clone();
        let next_id = Arc::clone(&self.next_id);
        let streams = Arc::clone(&self.streams);
        let task = tokio::spawn(async move {
            loop {
                let Ok((tcp, _peer)) = listener.accept().await else {
                    break;
                };
                let _ = tcp.set_nodelay(true);
                let tunnel_id = next_id.fetch_add(1, Ordering::Relaxed);
                let (mut reader, mut writer) = tcp.into_split();
                let (write_tx, mut write_rx) = mpsc::unbounded_channel::<Vec<u8>>();

                let _ = out_tx.send(SessionMessage::TunnelOpen {
                    tunnel_id,
                    target_host: remote_host.clone(),
                    target_port: remote_port,
                });

                let out_read = out_tx.clone();
                let streams_cleanup = Arc::clone(&streams);
                let conn_task = tokio::spawn(async move {
                    let read_handle = tokio::spawn(async move {
                        let mut buf = vec![0u8; TUNNEL_CHUNK_BYTES];
                        loop {
                            match reader.read(&mut buf).await {
                                Ok(0) => {
                                    let _ = out_read.send(SessionMessage::TunnelClose {
                                        tunnel_id,
                                        reason: "local client eof".into(),
                                    });
                                    break;
                                }
                                Ok(n) => {
                                    if out_read
                                        .send(SessionMessage::TunnelData {
                                            tunnel_id,
                                            data: buf[..n].to_vec(),
                                        })
                                        .is_err()
                                    {
                                        break;
                                    }
                                }
                                Err(_) => {
                                    let _ = out_read.send(SessionMessage::TunnelClose {
                                        tunnel_id,
                                        reason: "local read error".into(),
                                    });
                                    break;
                                }
                            }
                        }
                    });

                    while let Some(chunk) = write_rx.recv().await {
                        if writer.write_all(&chunk).await.is_err() {
                            break;
                        }
                    }
                    let _ = writer.shutdown().await;
                    read_handle.abort();
                    if let Ok(mut g) = streams_cleanup.lock() {
                        g.remove(&tunnel_id);
                    }
                });

                if let Ok(mut g) = streams.lock() {
                    g.insert(
                        tunnel_id,
                        ActiveStream {
                            write_tx,
                            task: conn_task,
                        },
                    );
                }
            }
        });

        self.listeners.insert(bound_port, task);
        Ok(bound_port)
    }

    pub fn stop_forward(&mut self, local_port: u16) -> bool {
        if let Some(handle) = self.listeners.remove(&local_port) {
            handle.abort();
            return true;
        }
        false
    }

    pub fn handle_remote_data(&self, tunnel_id: u32, data: Vec<u8>) {
        if let Ok(g) = self.streams.lock() {
            if let Some(s) = g.get(&tunnel_id) {
                let _ = s.write_tx.send(data);
            }
        }
    }

    pub fn handle_remote_close(&self, tunnel_id: u32) {
        // Removing drops `write_tx`, allowing `conn_task` to flush any queued `TunnelData`
        // before calling `writer.shutdown()`.
        if let Ok(mut g) = self.streams.lock() {
            let _ = g.remove(&tunnel_id);
        }
    }

    pub fn stop_all(&mut self) {
        for (_, h) in self.listeners.drain() {
            h.abort();
        }
        if let Ok(mut g) = self.streams.lock() {
            for (_, s) in g.drain() {
                s.task.abort();
            }
        }
    }
}

impl Drop for ControllerTunnelManager {
    fn drop(&mut self) {
        self.stop_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn controller_and_host_tunnels_forward_tcp_echo_and_block_non_loopback() {
        // 1. Start a local echo server simulating a remote service on the host.
        let echo_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind echo");
        let echo_port = echo_listener.local_addr().expect("addr").port();
        let echo_task = tokio::spawn(async move {
            if let Ok((mut s, _)) = echo_listener.accept().await {
                let mut buf = [0u8; 256];
                if let Ok(n) = s.read(&mut buf).await {
                    let _ = s.write_all(&buf[..n]).await;
                }
            }
        });

        let (c2h_tx, mut c2h_rx) = mpsc::unbounded_channel::<SessionMessage>();
        let (h2c_tx, mut h2c_rx) = mpsc::unbounded_channel::<SessionMessage>();
        let mut ctrl = ControllerTunnelManager::new(c2h_tx);
        let mut host = HostTunnelManager::new(h2c_tx);

        // Non-loopback SSRF target must be rejected.
        assert!(!is_safe_loopback_target("192.168.1.1"));
        assert!(is_safe_loopback_target("127.0.0.1"));
        assert!(is_safe_loopback_target("localhost"));

        let local_port = ctrl
            .start_forward(0, "127.0.0.1".into(), echo_port)
            .await
            .expect("start forward");

        let mut client = TcpStream::connect(("127.0.0.1", local_port))
            .await
            .expect("connect local forward");
        client.write_all(b"zireael-tunnel-ping").await.expect("write");

        // Pump wire messages between controller and host managers.
        let mut got_echo = vec![0u8; 19];
        let read_fut = client.read_exact(&mut got_echo);
        tokio::pin!(read_fut);

        loop {
            tokio::select! {
                res = &mut read_fut => {
                    res.expect("read echo");
                    break;
                }
                Some(msg) = c2h_rx.recv() => {
                    match msg {
                        SessionMessage::TunnelOpen { tunnel_id, target_host, target_port } => {
                            host.open(tunnel_id, target_host, target_port, true);
                        }
                        SessionMessage::TunnelData { tunnel_id, data } => {
                            host.write_data(tunnel_id, data);
                        }
                        SessionMessage::TunnelClose { tunnel_id, .. } => {
                            host.close(tunnel_id);
                        }
                        _ => {}
                    }
                }
                Some(msg) = h2c_rx.recv() => {
                    match msg {
                        SessionMessage::TunnelData { tunnel_id, data } => {
                            ctrl.handle_remote_data(tunnel_id, data);
                        }
                        SessionMessage::TunnelClose { tunnel_id, .. } => {
                            ctrl.handle_remote_close(tunnel_id);
                        }
                        _ => {}
                    }
                }
            }
        }

        assert_eq!(&got_echo, b"zireael-tunnel-ping");
        ctrl.stop_all();
        host.close_all();
        echo_task.abort();
    }
}
