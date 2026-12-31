use std::time::{Duration, Instant};

use anyhow::Result;
use ed25519_dalek::SigningKey;
use ciri_transport::{
    ed25519_fingerprint, handshake_initiator, handshake_responder, HbbsClient, RelayConfig,
};
use rand::rngs::OsRng;

pub async fn run_relay_bench(
    server: String,
    relay: String,
    key: String,
    small_iters: usize,
    large_iters: usize,
    large_bytes: usize,
) -> Result<()> {
    let client = HbbsClient::new(RelayConfig {
        rendezvous_addr: server,
        relay_addr: relay,
        server_public_key: key,
        timeout: Duration::from_secs(10),
    });

    let wait = Duration::from_secs(10);
    let ctrl_key = SigningKey::generate(&mut OsRng);
    let host_key = SigningKey::generate(&mut OsRng);
    let ctrl_fp = ed25519_fingerprint(&ctrl_key.verifying_key());
    let host_fp = ed25519_fingerprint(&host_key.verifying_key());

    let t_setup = Instant::now();
    let (_uuid, ctrl_stream, host_stream) = client.open_relay_pair().await?;
    let (mut ch_ctrl, mut ch_host) = tokio::try_join!(
        handshake_initiator(ctrl_stream, &ctrl_key, Some(&host_fp), wait),
        handshake_responder(host_stream, &host_key, Some(&ctrl_fp), wait),
    )?;
    let pair_and_handshake_ms = t_setup.elapsed().as_secs_f64() * 1000.0;

    let small_payload = vec![0x5Au8; 4 * 1024];
    let large_payload = vec![0xA5u8; large_bytes];

    let small_sender = tokio::spawn(async move {
        for _ in 0..small_iters {
            ch_host.send(&small_payload).await?;
            let _ = ch_host.recv(wait).await?;
        }
        for _ in 0..large_iters {
            ch_host.send(&large_payload).await?;
            let _ = ch_host.recv(wait).await?;
        }
        Ok::<_, anyhow::Error>(())
    });

    let mut small_ms = Vec::with_capacity(small_iters);
    for _ in 0..small_iters {
        let t = Instant::now();
        let got = ch_ctrl.recv(wait).await?;
        anyhow::ensure!(got.len() == 4 * 1024, "small payload len mismatch");
        ch_ctrl.send(b"ok").await?;
        small_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }

    let mut large_ms = Vec::with_capacity(large_iters);
    let t_bulk = Instant::now();
    for _ in 0..large_iters {
        let t = Instant::now();
        let got = ch_ctrl.recv(wait).await?;
        anyhow::ensure!(got.len() == large_bytes, "large payload len mismatch");
        ch_ctrl.send(b"ok").await?;
        large_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let bulk_secs = t_bulk.elapsed().as_secs_f64();
    small_sender.await??;

    small_ms.sort_by(|a, b| a.total_cmp(b));
    large_ms.sort_by(|a, b| a.total_cmp(b));

    let total_mb = (large_bytes * large_iters) as f64 / (1024.0 * 1024.0);
    let throughput_mb_s = if bulk_secs > 0.0 {
        total_mb / bulk_secs
    } else {
        0.0
    };

    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "pair_and_handshake_ms": round2(pair_and_handshake_ms),
            "small_4kib_iters": small_iters,
            "small_4kib_p50_ms": round2(percentile(&small_ms, 0.50)),
            "small_4kib_max_ms": round2(small_ms.last().copied().unwrap_or(0.0)),
            "large_bytes": large_bytes,
            "large_iters": large_iters,
            "large_min_ms": round2(large_ms.first().copied().unwrap_or(0.0)),
            "large_p50_ms": round2(percentile(&large_ms, 0.50)),
            "large_max_ms": round2(large_ms.last().copied().unwrap_or(0.0)),
            "large_throughput_mb_s": round2(throughput_mb_s),
        }))?
    );
    Ok(())
}

fn percentile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * q).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}
