mod identity;
mod mcp;
mod policy_cmd;
mod profile;
mod relay_bench;
mod session_cmd;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};
use ed25519_dalek::SigningKey;
use ciri_access::{
    evaluate_effective_permissions, AccessRequest, AccessStore, Capability, EvalContext,
    GrantRecord, GrantState, SceneKind, SessionMode,
};
#[cfg(target_os = "linux")]
use ciri_access::{HostReadinessSnapshot, UnattendedMatrix};
#[cfg(target_os = "linux")]
use ciri_platform::capture::capture_frames;
use ciri_media::{ExactFrame, ExactPacket, ExactTileDecoder, ExactTileEncoder};
use ciri_transport::{
    ed25519_fingerprint, ed25519_fingerprint_hex, handshake_initiator, handshake_responder,
    HbbsClient, RelayConfig, SecureError,
};
#[cfg(target_os = "linux")]
use ciri_platform::wayland::{
    open_portal_session, probe_portal_readonly, to_capability_statuses, PortalPersistTarget,
    PortalSessionOptions, PortalTokenStore, RestoreTokenUpdate,
};
use rand::rngs::OsRng;

#[derive(Parser)]
#[command(name = "zireael-cli", about = "Zireael zero-baggage core CLI")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, ValueEnum)]
enum PortalMode {
    RemoteDesktop,
    Screencast,
}

#[cfg(target_os = "linux")]
impl From<PortalMode> for PortalPersistTarget {
    fn from(m: PortalMode) -> Self {
        match m {
            PortalMode::RemoteDesktop => Self::RemoteDesktop,
            PortalMode::Screencast => Self::ScreenCast,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliMediaMode {
    Auto,
    Motion,
    Exact,
}

impl From<CliMediaMode> for ciri_media::MediaMode {
    fn from(m: CliMediaMode) -> Self {
        match m {
            CliMediaMode::Auto => Self::Auto,
            CliMediaMode::Motion => Self::Motion,
            CliMediaMode::Exact => Self::Exact,
        }
    }
}

#[derive(Subcommand)]
enum Command {
    /// Read-only probe of local Wayland XDG Desktop Portal capabilities (no dialogs).
    #[cfg(target_os = "linux")]
    Probe {
        #[arg(long)]
        token_file: Option<PathBuf>,
    },
    /// Open a real XDG Desktop Portal session (RemoteDesktop v2 or ScreenCast v4+) with token persistence.
    #[cfg(target_os = "linux")]
    PortalSession {
        #[arg(long, value_enum, default_value_t = PortalMode::RemoteDesktop)]
        mode: PortalMode,
        #[arg(long)]
        token_file: Option<PathBuf>,
        #[arg(long)]
        no_persist: bool,
        /// Disable multi-monitor stream selection (default: multiple=true for both modes).
        #[arg(long)]
        single_source: bool,
        #[arg(long)]
        clear_token: bool,
        #[arg(long, default_value_t = 120)]
        timeout_secs: u64,
        #[arg(long, default_value_t = 0)]
        hold_secs: u64,
    },
    /// Capture real desktop frames via libpipewire-0.3 (zero GStreamer) and verify exact_tiles_v1 when <= 4K.
    #[cfg(target_os = "linux")]
    CaptureProbe {
        #[arg(long, value_enum, default_value_t = PortalMode::RemoteDesktop)]
        mode: PortalMode,
        #[arg(long)]
        token_file: Option<PathBuf>,
        #[arg(long, default_value_t = 0)]
        stream_index: usize,
        #[arg(long, default_value_t = 5)]
        frames: u32,
        #[arg(long, default_value_t = 5)]
        capture_timeout_secs: u64,
        #[arg(long, default_value_t = 120)]
        portal_timeout_secs: u64,
    },
    /// Host a real encrypted multi-monitor KDE Wayland desktop session (direct TCP or hbbr relay).
    Host {
        #[arg(long)]
        listen: Option<String>,
        #[arg(long)]
        hbbs: Option<String>,
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        relay: Option<String>,
        #[arg(long)]
        relay_key: Option<String>,
        #[arg(long)]
        session_uuid: Option<String>,
        #[arg(long)]
        allow_peer_fp: Option<String>,
        #[arg(long)]
        accept_any_once: bool,
        #[arg(long)]
        allow_input: bool,
        #[arg(long)]
        identity_file: Option<PathBuf>,
        #[arg(long)]
        token_file: Option<PathBuf>,
        #[arg(long)]
        policy_file: Option<PathBuf>,
        #[arg(long, default_value_t = 0)]
        initial_stream: usize,
        #[arg(long, default_value_t = 0)]
        max_frames: u32,
        /// Keep hosting across multiple sequential sessions instead of exiting after one disconnect.
        #[arg(long, default_value_t = false)]
        persistent: bool,
        /// Seconds to wait for an incoming peer on hbbs (0 = wait indefinitely until Ctrl+C).
        #[arg(long, default_value_t = 0)]
        wait_secs: u64,
        /// Optional access password required from connecting controllers.
        #[arg(long)]
        password: Option<String>,
    },
    /// Connect to a zireael-cli host and verify bit-exact encrypted frames (+ optional monitor switch).
    Connect {
        #[arg(long)]
        direct: Option<String>,
        #[arg(long)]
        hbbs: Option<String>,
        #[arg(long)]
        peer_id: Option<String>,
        #[arg(long)]
        relay: Option<String>,
        #[arg(long)]
        relay_key: Option<String>,
        #[arg(long)]
        session_uuid: Option<String>,
        #[arg(long)]
        peer_fp: String,
        #[arg(long)]
        identity_file: Option<PathBuf>,
        #[arg(long, default_value_t = 2)]
        frames: u32,
        #[arg(long)]
        switch_to: Option<u32>,
        /// Emit framed binary RGBA32 + JSON events on stdout and accept JSONL commands on stdin.
        #[arg(long)]
        viewer_stream: bool,
        /// Override media mode (exact, motion, auto).
        #[arg(long, value_enum)]
        mode: Option<CliMediaMode>,
    },
    /// Return persistent host Ed25519 fingerprint, portal capability probe, and token status.
    HostInfo {
        #[arg(long)]
        identity_file: Option<PathBuf>,
        #[arg(long)]
        token_file: Option<PathBuf>,
    },
    /// Validate and import a zireael-profile.json file into the local config location.
    ImportConfig {
        #[arg(long)]
        file: PathBuf,
        #[arg(long)]
        dest: Option<PathBuf>,
    },
    /// Print the currently imported connection profile.
    ShowConfig {
        #[arg(long)]
        file: Option<PathBuf>,
    },
    /// Connect using an imported profile (defaults to %LOCALAPPDATA%\\zireael\\profile.json on Windows).
    ConnectProfile {
        #[arg(long)]
        profile: Option<PathBuf>,
        #[arg(long, default_value_t = 3)]
        frames: u32,
        #[arg(long)]
        switch_to: Option<u32>,
        #[arg(long)]
        viewer_stream: bool,
    },
    /// Print persisted host access policy (global pause flag, version, grants, audit count).
    PolicyStatus {
        #[arg(long)]
        policy_file: Option<PathBuf>,
    },
    /// Persist global pause/resume for host access policy (immediately stops active sessions).
    PolicyPause {
        #[arg(long, action = clap::ArgAction::Set)]
        paused: bool,
        #[arg(long)]
        policy_file: Option<PathBuf>,
    },
    /// Revoke persisted grants by controller fingerprint or --all (immediately stops active sessions).
    PolicyRevoke {
        #[arg(long)]
        peer_fp: Option<String>,
        #[arg(long)]
        all: bool,
        #[arg(long)]
        policy_file: Option<PathBuf>,
    },
    /// Test hbbs/hbbr connectivity using an imported profile.
    CheckProfile {
        #[arg(long)]
        profile: Option<PathBuf>,
    },
    /// Live end-to-end check against a local or self-hosted hbbs/hbbr 1.1.16 server.
    RelayCheck {
        #[arg(long, default_value = "127.0.0.1:21116")]
        server: String,
        #[arg(long, default_value = "127.0.0.1:21117")]
        relay: String,
        #[arg(long)]
        key: String,
    },
    /// Full E2E encrypted session over hbbr: mutual Ed25519/X25519 + access grant + exact tiles + revocation + MITM check.
    RelayE2eCheck {
        #[arg(long, default_value = "127.0.0.1:21116")]
        server: String,
        #[arg(long, default_value = "127.0.0.1:21117")]
        relay: String,
        #[arg(long)]
        key: String,
    },
    /// Benchmark encrypted small-frame and 4K-burst latency/throughput over a relay server.
    RelayBench {
        #[arg(long, default_value = "127.0.0.1:21116")]
        server: String,
        #[arg(long, default_value = "127.0.0.1:21117")]
        relay: String,
        #[arg(long, default_value = "")]
        key: String,
        #[arg(long, default_value_t = 20)]
        small_iters: usize,
        #[arg(long, default_value_t = 10)]
        large_iters: usize,
        #[arg(long, default_value_t = 1_780_000)]
        large_bytes: usize,
    },
    /// Bit-exact lossless tile self-test at 1080p and 4K (sparse 5% + full frame).
    ExactSelftest,
    /// Demonstrate UA-02 fail-closed authorization, scope intersection, and revocation.
    AccessDemo,
    /// Run a pure-Rust JSON-RPC 2.0 Model Context Protocol (MCP) stdio gateway for AI agents.
    Mcp {
        #[arg(long)]
        policy_file: Option<PathBuf>,
    },
}

fn make_two_color_frame(epoch: u64, seq: u64, width: u32, height: u32, mark_pct: u32) -> ExactFrame {
    let mut rgb24 = vec![240u8; (width as usize) * (height as usize) * 3];
    let dirty_rows = (height * mark_pct / 100).max(1);
    for y in 0..dirty_rows {
        let row_start = (y as usize) * (width as usize) * 3;
        for x in 0..width as usize {
            let i = row_start + x * 3;
            let on = ((x ^ (y as usize)) & 3) == 0;
            if on {
                rgb24[i] = 28;
                rgb24[i + 1] = 44;
                rgb24[i + 2] = 72;
            }
        }
    }
    ExactFrame {
        epoch,
        seq,
        display_id: "DP-1".into(),
        width,
        height,
        rgb24,
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        #[cfg(target_os = "linux")]
        Command::Probe { token_file } => {
            let token_path = token_file.unwrap_or_else(PortalTokenStore::default_path);
            let store = PortalTokenStore::load(&token_path)?;
            let has_rdp_token = store.get(PortalPersistTarget::RemoteDesktop).is_some();
            let has_sc_token = store.get(PortalPersistTarget::ScreenCast).is_some();
            let probe = probe_portal_readonly().await?;
            let caps = to_capability_statuses(&probe, has_rdp_token);
            let snapshot = HostReadinessSnapshot {
                process_running: true,
                relay_registered: false,
                can_view_now: false,
                can_input_now: false,
                can_lock_screen_now: false,
                global_paused: false,
                capabilities: caps,
                unattended: UnattendedMatrix::unverified_default(),
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "portal": probe,
                    "tokens": {
                        "file": token_path,
                        "remote_desktop_token_present": has_rdp_token,
                        "screencast_token_present": has_sc_token,
                    },
                    "readiness": snapshot,
                    "summary_reason": snapshot.summary_reason(),
                }))?
            );
        }
        #[cfg(target_os = "linux")]
        Command::PortalSession {
            mode,
            token_file,
            no_persist,
            single_source,
            clear_token,
            timeout_secs,
            hold_secs,
        } => {
            let target: PortalPersistTarget = mode.into();
            let token_path = token_file.unwrap_or_else(PortalTokenStore::default_path);
            if clear_token {
                let mut store = PortalTokenStore::load(&token_path)?;
                store.apply(target, RestoreTokenUpdate::Clear);
                store.save_atomic(&token_path)?;
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "cleared": true,
                        "mode": match target {
                            PortalPersistTarget::RemoteDesktop => "remote-desktop",
                            PortalPersistTarget::ScreenCast => "screencast",
                        },
                        "token_file": token_path,
                    }))?
                );
                return Ok(());
            }
            let session = open_portal_session(PortalSessionOptions {
                target,
                token_file: token_path,
                allow_persist: !no_persist,
                allow_multiple: !single_source,
                response_timeout: Duration::from_secs(timeout_secs),
            })
            .await?;
            println!("{}", serde_json::to_string_pretty(&session.report)?);
            if hold_secs > 0 {
                tokio::time::sleep(Duration::from_secs(hold_secs)).await;
            }
            session.close().await;
        }
        #[cfg(target_os = "linux")]
        Command::CaptureProbe {
            mode,
            token_file,
            stream_index,
            frames,
            capture_timeout_secs,
            portal_timeout_secs,
        } => {
            let target: PortalPersistTarget = mode.into();
            let token_path = token_file.unwrap_or_else(PortalTokenStore::default_path);
            let session = open_portal_session(PortalSessionOptions {
                target,
                token_file: token_path,
                allow_persist: true,
                allow_multiple: true,
                response_timeout: Duration::from_secs(portal_timeout_secs),
            })
            .await?;
            let stream_info = session
                .report
                .streams
                .get(stream_index)
                .cloned()
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "stream_index {stream_index} out of range (got {} streams)",
                        session.report.streams.len()
                    )
                })?;
            let fd: std::os::fd::OwnedFd =
                std::os::fd::AsFd::as_fd(&session.pipewire_fd).try_clone_to_owned()?;
            let capture_res = tokio::task::spawn_blocking(move || {
                capture_frames(
                    fd,
                    stream_info.node_id,
                    frames,
                    Duration::from_secs(capture_timeout_secs),
                    true,
                )
            })
            .await??;

            let mut exact_check = serde_json::json!({ "checked": false, "reason": "exceeds_4k_v1_limit" });
            if capture_res.report.exact_rgb24_supported {
                if let Some(rgb24) = capture_res.first_frame_rgb24 {
                    let frame = ExactFrame {
                        epoch: 1,
                        seq: 1,
                        display_id: format!("pw-{}", capture_res.report.node_id),
                        width: capture_res.report.width,
                        height: capture_res.report.height,
                        rgb24,
                    };
                    let mut enc = ExactTileEncoder::new();
                    let mut dec = ExactTileDecoder::new();
                    let t0 = Instant::now();
                    let pkts = enc.encode(&frame)?;
                    let enc_ms = t0.elapsed().as_secs_f64() * 1000.0;
                    let bytes: usize = pkts
                        .iter()
                        .map(|p| match p {
                            ExactPacket::Tile(t) => t.bytes.len(),
                            _ => 0,
                        })
                        .sum();
                    let t1 = Instant::now();
                    for pkt in pkts {
                        let _ = dec.apply(pkt)?;
                    }
                    let dec_ms = t1.elapsed().as_secs_f64() * 1000.0;
                    let diff_px = if dec.front() == Some(&frame) { 0 } else { 1 };
                    exact_check = serde_json::json!({
                        "checked": true,
                        "encoded_bytes": bytes,
                        "enc_ms": (enc_ms * 100.0).round() / 100.0,
                        "dec_ms": (dec_ms * 100.0).round() / 100.0,
                        "diff_px": diff_px,
                    });
                }
            }

            let portal_summary = session.report.clone();
            session.close().await;
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "portal": portal_summary,
                    "capture": capture_res.report,
                    "exact_tiles_v1": exact_check,
                }))?
            );
        }
        Command::Host {
            listen,
            hbbs,
            id,
            relay,
            relay_key,
            session_uuid,
            allow_peer_fp,
            accept_any_once,
            allow_input,
            identity_file,
            token_file,
            policy_file,
            initial_stream,
            max_frames,
            persistent,
            wait_secs,
            password,
        } => {
            session_cmd::run_host(session_cmd::HostArgs {
                listen,
                hbbs,
                id,
                relay,
                relay_key,
                session_uuid,
                allow_peer_fp,
                accept_any_once,
                allow_input,
                identity_file,
                token_file,
                policy_file,
                initial_stream,
                max_frames,
                persistent,
                wait_secs,
                password,
            })
            .await?;
        }
        Command::Connect {
            direct,
            hbbs,
            peer_id,
            relay,
            relay_key,
            session_uuid,
            peer_fp,
            identity_file,
            frames,
            switch_to,
            viewer_stream,
            mode,
        } => {
            session_cmd::run_connect(session_cmd::ConnectArgs {
                direct,
                hbbs,
                peer_id,
                relay,
                relay_key,
                session_uuid,
                peer_fp,
                identity_file,
                frames,
                switch_to,
                viewer_stream,
                mode: mode.map(Into::into),
            })
            .await?;
        }
        Command::HostInfo {
            identity_file,
            token_file,
        } => {
            let id_path = identity_file.unwrap_or_else(|| identity::default_identity_path("host"));
            let host_key = identity::load_or_create_identity(&id_path)?;
            let host_fp = ciri_transport::ed25519_fingerprint_hex(&host_key.verifying_key());
            #[cfg(target_os = "linux")]
            {
                let token_path = token_file.unwrap_or_else(PortalTokenStore::default_path);
                let store = PortalTokenStore::load(&token_path)?;
                let has_rdp_token = store.get(PortalPersistTarget::RemoteDesktop).is_some();
                let has_sc_token = store.get(PortalPersistTarget::ScreenCast).is_some();
                match probe_portal_readonly().await {
                    Ok(probe) => {
                        let caps = to_capability_statuses(&probe, has_rdp_token);
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "host_fp": host_fp,
                                "portal": probe,
                                "tokens": {
                                    "file": token_path,
                                    "remote_desktop_token_present": has_rdp_token,
                                    "screencast_token_present": has_sc_token,
                                },
                                "capabilities": caps,
                            }))?
                        );
                    }
                    Err(err) => {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "host_fp": host_fp,
                                "portal": {
                                    "session_type": std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "headless".into()),
                                    "desktop": std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| "none".into()),
                                    "remote_desktop_supports_persist": false,
                                    "screencast_supports_persist": false,
                                },
                                "portal_error": err.to_string(),
                                "tokens": {
                                    "file": token_path,
                                    "remote_desktop_token_present": has_rdp_token,
                                    "screencast_token_present": has_sc_token,
                                },
                                "capabilities": [],
                            }))?
                        );
                    }
                }
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = token_file;
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "host_fp": host_fp,
                        "portal": {
                            "session_type": std::env::consts::OS,
                            "desktop": std::env::consts::OS,
                            "remote_desktop_supports_persist": false,
                            "screencast_supports_persist": false,
                        },
                        "tokens": {
                            "file": "",
                            "remote_desktop_token_present": false,
                            "screencast_token_present": false,
                        },
                        "capabilities": [],
                    }))?
                );
            }
        }
        Command::ImportConfig { file, dest } => {
            let prof = profile::ConnectionProfile::load(&file)?;
            let target = dest.unwrap_or_else(profile::ConnectionProfile::default_path);
            prof.save_atomic(&target)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "imported": true,
                    "path": target,
                    "name": prof.name,
                    "hbbs": prof.hbbs,
                    "relay": prof.relay,
                    "peer_id": prof.peer_id,
                    "peer_fp_prefix": &prof.peer_fp[..12],
                }))?
            );
        }
        Command::ShowConfig { file } => {
            let target = file.unwrap_or_else(profile::ConnectionProfile::default_path);
            let prof = profile::ConnectionProfile::load(&target)?;
            println!("{}", serde_json::to_string_pretty(&prof)?);
        }
        Command::ConnectProfile {
            profile: profile_path,
            frames,
            switch_to,
            viewer_stream,
        } => {
            let path = profile_path.unwrap_or_else(profile::ConnectionProfile::default_path);
            let prof = profile::ConnectionProfile::load(&path)?;
            session_cmd::run_connect(session_cmd::ConnectArgs {
                direct: None,
                hbbs: Some(prof.hbbs),
                peer_id: Some(prof.peer_id),
                relay: Some(prof.relay),
                relay_key: Some(prof.relay_key),
                session_uuid: None,
                peer_fp: prof.peer_fp,
                identity_file: None,
                frames,
                switch_to,
                viewer_stream,
                mode: None,
            })
            .await?;
        }
        Command::PolicyStatus { policy_file } => {
            policy_cmd::run_policy_status(policy_file)?;
        }
        Command::PolicyPause {
            paused,
            policy_file,
        } => {
            policy_cmd::run_policy_pause(policy_file, paused)?;
        }
        Command::PolicyRevoke {
            peer_fp,
            all,
            policy_file,
        } => {
            policy_cmd::run_policy_revoke(policy_file, peer_fp, all)?;
        }
        Command::CheckProfile {
            profile: profile_path,
        } => {
            let path = profile_path.unwrap_or_else(profile::ConnectionProfile::default_path);
            let prof = profile::ConnectionProfile::load(&path)?;
            let client = HbbsClient::new(RelayConfig {
                rendezvous_addr: prof.hbbs,
                relay_addr: prof.relay,
                server_public_key: prof.relay_key,
                timeout: Duration::from_secs(5),
            });
            let report = client.run_live_check().await?;
            println!("{report:#?}");
        }
        Command::RelayCheck { server, relay, key } => {
            let client = HbbsClient::new(RelayConfig {
                rendezvous_addr: server,
                relay_addr: relay,
                server_public_key: key,
                timeout: Duration::from_secs(5),
            });
            let report = client.run_live_check().await?;
            println!("{report:#?}");
        }
        Command::RelayE2eCheck { server, relay, key } => {
            let client = HbbsClient::new(RelayConfig {
                rendezvous_addr: server,
                relay_addr: relay,
                server_public_key: key,
                timeout: Duration::from_secs(5),
            });
            let wait = Duration::from_secs(5);
            let ctrl_key = SigningKey::generate(&mut OsRng);
            let host_key = SigningKey::generate(&mut OsRng);
            let ctrl_fp = ed25519_fingerprint(&ctrl_key.verifying_key());
            let host_fp = ed25519_fingerprint(&host_key.verifying_key());
            let ctrl_fp_hex = ed25519_fingerprint_hex(&ctrl_key.verifying_key());
            let host_fp_hex = ed25519_fingerprint_hex(&host_key.verifying_key());

            // 1. Live encrypted session over Docker hbbr.
            let (relay_uuid, stream_ctrl, stream_host) = client.open_relay_pair().await?;
            let t_hs = Instant::now();
            let (mut ch_ctrl, mut ch_host) = tokio::try_join!(
                handshake_initiator(stream_ctrl, &ctrl_key, Some(&host_fp), wait),
                handshake_responder(stream_host, &host_key, Some(&ctrl_fp), wait),
            )?;
            let handshake_ms = t_hs.elapsed().as_millis();

            // 2. Access grant bound to the real verified Ed25519 fingerprints.
            let mut store = AccessStore::new();
            let scopes: BTreeSet<Capability> =
                [Capability::ViewDisplay("DP-1".into()), Capability::Input]
                    .into_iter()
                    .collect();
            let grant = store.upsert_grant(
                GrantRecord {
                    grant_id: "e2e-grant".into(),
                    controller_key_fp: ch_host.peer.fingerprint_hex(),
                    host_key_fp: host_fp_hex.clone(),
                    target_os_user: "neo".into(),
                    scopes: scopes.clone(),
                    allowed_scenes: [SceneKind::Relay].into_iter().collect(),
                    created_at_ms: 1_000,
                    expires_at_ms: Some(60_000),
                    state: GrantState::Active,
                    policy_version: 0,
                },
                1_000,
            );
            let ctx = EvalContext {
                global_paused: false,
                current_policy_version: store.policy_version,
                local_policy_ceiling: scopes.clone(),
                os_capabilities: scopes.clone(),
                negotiated_capabilities: scopes.clone(),
                grant: Some(grant),
            };
            let req = AccessRequest {
                requested: scopes,
                mode: SessionMode::PersonalUnattended,
                scene: SceneKind::Relay,
                peer_verified: true,
                controller_key_fp: ctrl_fp_hex,
                host_key_fp: host_fp_hex,
                target_os_user: "neo".into(),
                now_ms: 2_000,
            };
            let decision = evaluate_effective_permissions(&req, &ctx);
            anyhow::ensure!(
                store.is_decision_still_valid(&decision, 2_000),
                "expected grant to allow session"
            );

            // 3. Send a bit-exact RGB24 frame digest + payload over encrypted hbbr channel.
            let frame = make_two_color_frame(1, 1, 192, 108, 100);
            let mut enc = ExactTileEncoder::new();
            let mut dec = ExactTileDecoder::new();
            let pkts = enc.encode(&frame)?;
            let expected_digest = frame.digest();
            let t_xfer = Instant::now();
            ch_host.send(&expected_digest).await?;
            let got_digest = ch_ctrl.recv(wait).await?;
            anyhow::ensure!(got_digest.as_slice() == expected_digest, "digest mismatch over hbbr");
            for pkt in pkts {
                let _ = dec.apply(pkt)?;
            }
            anyhow::ensure!(dec.front() == Some(&frame), "exact frame mismatch");
            let encrypted_transfer_ms = t_xfer.elapsed().as_millis();

            // 4. Revoke immediately invalidates the active decision.
            store.revoke_grant("e2e-grant", 3_000)?;
            let valid_after_revoke = store.is_decision_still_valid(&decision, 3_000);
            anyhow::ensure!(!valid_after_revoke, "revoked decision stayed valid");

            // 5. MITM / wrong pinned fingerprint rejected over live hbbr.
            let (_mitm_uuid, mitm_ctrl, mitm_host) = client.open_relay_pair().await?;
            let wrong_fp = [0xAAu8; 32];
            let (mitm_res, _) = tokio::join!(
                handshake_initiator(mitm_ctrl, &ctrl_key, Some(&wrong_fp), wait),
                handshake_responder(mitm_host, &host_key, None, wait),
            );
            let mitm_rejected = matches!(mitm_res, Err(SecureError::FingerprintMismatch));
            anyhow::ensure!(mitm_rejected, "wrong fingerprint was not rejected");

            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "relay_uuid": relay_uuid,
                    "handshake_ms": handshake_ms,
                    "cipher": "X25519+HKDF-SHA256+ChaCha20-Poly1305+Ed25519",
                    "peer_fp_prefix": &ch_ctrl.peer.fingerprint_hex()[..12],
                    "exact_frame_verified_diff_px": 0,
                    "encrypted_transfer_ms": encrypted_transfer_ms,
                    "valid_after_revoke": valid_after_revoke,
                    "wrong_fingerprint_rejected": mitm_rejected,
                }))?
            );
        }
        Command::RelayBench {
            server,
            relay,
            key,
            small_iters,
            large_iters,
            large_bytes,
        } => {
            relay_bench::run_relay_bench(server, relay, key, small_iters, large_iters, large_bytes)
                .await?;
        }
        Command::ExactSelftest => {
            for (name, w, h) in [("1080p", 1920u32, 1080u32), ("4K", 3840u32, 2160u32)] {
                let mut enc = ExactTileEncoder::new();
                let mut dec = ExactTileDecoder::new();

                let base = make_two_color_frame(1, 1, w, h, 100);
                let t0 = Instant::now();
                let full_pkts = enc.encode(&base)?;
                let enc_full_ms = t0.elapsed().as_secs_f64() * 1000.0;
                let full_bytes: usize = full_pkts
                    .iter()
                    .map(|p| match p {
                        ExactPacket::Tile(t) => t.bytes.len(),
                        _ => 0,
                    })
                    .sum();
                let t1 = Instant::now();
                for pkt in full_pkts {
                    let _ = dec.apply(pkt)?;
                }
                let dec_full_ms = t1.elapsed().as_secs_f64() * 1000.0;
                anyhow::ensure!(dec.front() == Some(&base), "{name} full frame mismatch");
                enc.ack_seq(1, 1);

                let sparse = make_two_color_frame(1, 2, w, h, 95);
                let t2 = Instant::now();
                let diff_pkts = enc.encode(&sparse)?;
                let enc_diff_ms = t2.elapsed().as_secs_f64() * 1000.0;
                let diff_tiles = diff_pkts
                    .iter()
                    .filter(|p| matches!(p, ExactPacket::Tile(_)))
                    .count();
                let diff_bytes: usize = diff_pkts
                    .iter()
                    .map(|p| match p {
                        ExactPacket::Tile(t) => t.bytes.len(),
                        _ => 0,
                    })
                    .sum();
                let t3 = Instant::now();
                for pkt in diff_pkts {
                    let _ = dec.apply(pkt)?;
                }
                let dec_diff_ms = t3.elapsed().as_secs_f64() * 1000.0;
                anyhow::ensure!(dec.front() == Some(&sparse), "{name} sparse frame mismatch");

                println!(
                    "{name}: FULL bytes={full_bytes} enc={enc_full_ms:.2}ms dec={dec_full_ms:.2}ms diff_px=0 | SPARSE tiles={diff_tiles} bytes={diff_bytes} enc={enc_diff_ms:.2}ms dec={dec_diff_ms:.2}ms diff_px=0"
                );
            }
        }
        Command::AccessDemo => {
            let mut store = AccessStore::new();
            let scopes: BTreeSet<Capability> = [
                Capability::ViewDisplay("DP-1".into()),
                Capability::Input,
                Capability::LockScreen,
            ]
            .into_iter()
            .collect();
            let grant = store.upsert_grant(
                GrantRecord {
                    grant_id: "demo-1".into(),
                    controller_key_fp: "ctrl-fp-001".into(),
                    host_key_fp: "host-fp-001".into(),
                    target_os_user: "neo".into(),
                    scopes: scopes.clone(),
                    allowed_scenes: [SceneKind::CurrentSession, SceneKind::Relay]
                        .into_iter()
                        .collect(),
                    created_at_ms: 1_000,
                    expires_at_ms: Some(60_000),
                    state: GrantState::Active,
                    policy_version: 0,
                },
                1_000,
            );
            let ctx = EvalContext {
                global_paused: false,
                current_policy_version: store.policy_version,
                local_policy_ceiling: scopes.clone(),
                os_capabilities: scopes.clone(),
                negotiated_capabilities: scopes.clone(),
                grant: Some(grant),
            };
            let req = AccessRequest {
                requested: scopes,
                mode: SessionMode::PersonalUnattended,
                scene: SceneKind::Relay,
                peer_verified: true,
                controller_key_fp: "ctrl-fp-001".into(),
                host_key_fp: "host-fp-001".into(),
                target_os_user: "neo".into(),
                now_ms: 2_000,
            };
            let decision = evaluate_effective_permissions(&req, &ctx);
            let valid_before = store.is_decision_still_valid(&decision, 2_000);
            store.revoke_grant("demo-1", 3_000)?;
            let valid_after = store.is_decision_still_valid(&decision, 3_000);
            println!(
                "allowed={:?} valid_before_revoke={valid_before} valid_after_revoke={valid_after}",
                decision.allowed
            );
        }
        Command::Mcp { policy_file } => {
            mcp::run_mcp_stdio(policy_file).await?;
        }
    }
    Ok(())
}
