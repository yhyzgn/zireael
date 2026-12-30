use std::net::IpAddr;
use std::time::Duration;

use anyhow::Result;
use clap::Parser;
use sr_relay_server::{ServerConfig, ServerHandle};

#[derive(Parser, Debug)]
#[command(
    name = "starrift-relay",
    about = "Pure-Rust zero-throttling rendezvous + relay server (hbbs/hbbr 1.1.16 wire-compatible)"
)]
struct Cli {
    /// IP address to bind (default 0.0.0.0)
    #[arg(long, env = "SR_RELAY_BIND", default_value = "0.0.0.0")]
    bind: IpAddr,

    /// Rendezvous UDP+TCP port (online check binds rendezvous_port - 1)
    #[arg(long, env = "SR_RENDEZVOUS_PORT", default_value_t = 21116)]
    rendezvous_port: u16,

    /// Relay TCP port
    #[arg(long, env = "SR_RELAY_PORT", default_value_t = 21117)]
    relay_port: u16,

    /// Public relay address advertised to peers (e.g. 172.16.103.126:21117 or relay.example.com:21117)
    #[arg(long, env = "SR_ADVERTISE_RELAY")]
    advertise_relay: Option<String>,

    /// Shared access key required in RequestRelay.licence_key (leave empty to allow open LAN use)
    #[arg(long, env = "SR_RELAY_KEY")]
    key: Option<String>,

    /// Peer registration TTL in seconds
    #[arg(long, env = "SR_PEER_TTL_SECS", default_value_t = 90)]
    peer_ttl_secs: u64,

    /// Unpaired relay waiter TTL in seconds
    #[arg(long, env = "SR_PENDING_RELAY_TTL_SECS", default_value_t = 30)]
    pending_relay_ttl_secs: u64,

    /// Bidirectional relay buffer size in KiB per direction
    #[arg(long, env = "SR_RELAY_BUF_KIB", default_value_t = 256)]
    relay_buf_kib: usize,

    /// Periodic JSON metrics log interval in seconds (0 disables periodic metrics)
    #[arg(long, env = "SR_METRICS_INTERVAL_SECS", default_value_t = 60)]
    metrics_interval_secs: u64,

    /// Probe local rendezvous and relay TCP ports and exit 0 if healthy (for container HEALTHCHECK)
    #[arg(long, default_value_t = false)]
    healthcheck: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    if cli.healthcheck {
        return run_healthcheck(cli.rendezvous_port, cli.relay_port).await;
    }
    let key_configured = cli.key.as_deref().is_some_and(|k| !k.is_empty());

    let cfg = ServerConfig {
        bind_ip: cli.bind,
        rendezvous_port: cli.rendezvous_port,
        relay_port: cli.relay_port,
        advertise_relay: cli.advertise_relay.filter(|s| !s.is_empty()),
        access_key: cli.key.filter(|s| !s.is_empty()),
        peer_ttl: Duration::from_secs(cli.peer_ttl_secs.max(10)),
        pending_relay_ttl: Duration::from_secs(cli.pending_relay_ttl_secs.max(5)),
        relay_buf_bytes: cli.relay_buf_kib.clamp(16, 4096) * 1024,
        ..ServerConfig::default()
    };

    let server = ServerHandle::start(cfg).await?;
    let addrs = server.addrs();
    eprintln!(
        "{}",
        serde_json::json!({
            "event": "starrift_relay_started",
            "online_tcp": addrs.online_addr.to_string(),
            "rendezvous_udp_tcp": addrs.rendezvous_addr.to_string(),
            "relay_tcp": addrs.relay_addr.to_string(),
            "access_key_required": key_configured,
            "relay_buf_kib": cli.relay_buf_kib.clamp(16, 4096),
        })
    );

    if cli.metrics_interval_secs > 0 {
        let mut tick = tokio::time::interval(Duration::from_secs(cli.metrics_interval_secs));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await;
        loop {
            tokio::select! {
                _ = shutdown_signal() => break,
                _ = tick.tick() => {
                    eprintln!(
                        "{}",
                        serde_json::json!({
                            "event": "starrift_relay_metrics",
                            "metrics": server.metrics(),
                        })
                    );
                }
            }
        }
    } else {
        shutdown_signal().await;
    }

    eprintln!(
        "{}",
        serde_json::json!({
            "event": "starrift_relay_stopping",
            "metrics": server.metrics(),
        })
    );
    server.shutdown().await;
    Ok(())
}

async fn run_healthcheck(rendezvous_port: u16, relay_port: u16) -> Result<()> {
    anyhow::ensure!(rendezvous_port >= 2, "invalid rendezvous_port");
    let wait = Duration::from_secs(2);
    let online_addr = format!("127.0.0.1:{}", rendezvous_port - 1);
    let rendezvous_addr = format!("127.0.0.1:{rendezvous_port}");
    let relay_addr = format!("127.0.0.1:{relay_port}");
    tokio::time::timeout(wait, tokio::net::TcpStream::connect(&online_addr)).await??;
    tokio::time::timeout(wait, tokio::net::TcpStream::connect(&rendezvous_addr)).await??;
    tokio::time::timeout(wait, tokio::net::TcpStream::connect(&relay_addr)).await??;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}
