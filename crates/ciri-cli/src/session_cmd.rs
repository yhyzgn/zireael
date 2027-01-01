#[cfg(target_os = "linux")]
use std::collections::BTreeSet;
use std::io::{self, BufRead, Write};
#[cfg(target_os = "linux")]
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
#[cfg(target_os = "linux")]
use ciri_access::{
    evaluate_effective_permissions, AccessRequest, Capability, EvalContext,
    GrantRecord, GrantState, SceneKind, SessionMode,
};
#[cfg(target_os = "linux")]
use ciri_platform::capture::MultiPipeWireCapture;
#[cfg(all(target_os = "linux", not(feature = "h264")))]
use ciri_media::{encode_motion_jpeg, MOTION_DEFAULT_QUALITY};
#[cfg(feature = "h264")]
use ciri_media::H264Decoder;
#[cfg(all(target_os = "linux", feature = "h264"))]
use ciri_media::H264Encoder;
#[cfg(target_os = "linux")]
use ciri_media::{
    ExactFrame, ExactTileEncoder, MediaMode, StreamDescriptor, MOTION_DIRTY_TILE_THRESHOLD,
};
use ciri_media::{ExactPacket, ExactTileDecoder, MediaMode as WireMediaMode, SessionMessage, TileRect};
#[cfg(target_os = "linux")]
use ciri_transport::ed25519_fingerprint_hex;
use ciri_transport::{handshake_initiator, HbbsClient, RelayConfig, SecureChannel, SecureError};
#[cfg(target_os = "linux")]
use ciri_transport::handshake_responder;
#[cfg(target_os = "linux")]
use ciri_platform::wayland::{
    open_portal_session, PortalPersistTarget, PortalSessionOptions, PortalStreamInfo,
    PortalTokenStore,
};
#[cfg(target_os = "linux")]
use tokio::net::TcpListener;
use tokio::net::TcpStream;

use crate::identity::{default_identity_path, load_or_create_identity, parse_fingerprint_hex};
#[cfg(target_os = "linux")]
use crate::policy_cmd::{default_policy_path, load_or_init_policy, now_epoch_ms};

pub struct HostArgs {
    pub listen: Option<String>,
    pub hbbs: Option<String>,
    pub id: Option<String>,
    pub relay: Option<String>,
    pub relay_key: Option<String>,
    pub session_uuid: Option<String>,
    pub allow_peer_fp: Option<String>,
    pub accept_any_once: bool,
    pub allow_input: bool,
    pub identity_file: Option<PathBuf>,
    pub token_file: Option<PathBuf>,
    pub policy_file: Option<PathBuf>,
    pub initial_stream: usize,
    pub max_frames: u32,
    pub persistent: bool,
    pub wait_secs: u64,
    pub password: Option<String>,
}

pub struct ConnectArgs {
    pub direct: Option<String>,
    pub hbbs: Option<String>,
    pub peer_id: Option<String>,
    pub relay: Option<String>,
    pub relay_key: Option<String>,
    pub session_uuid: Option<String>,
    pub peer_fp: String,
    pub identity_file: Option<PathBuf>,
    pub frames: u32,
    pub switch_to: Option<u32>,
    pub viewer_stream: bool,
    pub mode: Option<WireMediaMode>,
}

#[cfg(target_os = "linux")]
fn build_stream_descriptors(streams: &[PortalStreamInfo]) -> Vec<StreamDescriptor> {
    streams
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let (width, height) = s.size.map_or((0, 0), |(w, h)| (w.max(0) as u32, h.max(0) as u32));
            let (pos_x, pos_y) = s.position.unwrap_or((0, 0));
            StreamDescriptor {
                index: i as u32,
                node_id: s.node_id,
                mapping_id: s.mapping_id.clone().unwrap_or_else(|| format!("stream-{i}")),
                width,
                height,
                pos_x,
                pos_y,
            }
        })
        .collect()
}

async fn send_msg(ch: &mut SecureChannel<TcpStream>, msg: &SessionMessage) -> Result<()> {
    let raw = msg.encode()?;
    ch.send(&raw).await?;
    Ok(())
}

async fn recv_msg(ch: &mut SecureChannel<TcpStream>, wait: Duration) -> Result<SessionMessage> {
    let raw = ch.recv(wait).await?;
    Ok(SessionMessage::decode(&raw)?)
}

#[cfg(target_os = "linux")]
fn is_peer_disconnect(err: &anyhow::Error) -> bool {
    if let Some(sec) = err.downcast_ref::<SecureError>() {
        return match sec {
            SecureError::Eof => true,
            SecureError::Io(io_err) => matches!(
                io_err.kind(),
                io::ErrorKind::BrokenPipe
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::UnexpectedEof
                    | io::ErrorKind::NotConnected
            ),
            _ => false,
        };
    }
    if let Some(io_err) = err.downcast_ref::<io::Error>() {
        return matches!(
            io_err.kind(),
            io::ErrorKind::BrokenPipe
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::UnexpectedEof
                | io::ErrorKind::NotConnected
        );
    }
    false
}

#[cfg(target_os = "linux")]
pub async fn run_host(args: HostArgs) -> Result<()> {
    if !args.persistent {
        return run_host_once(&args).await;
    }
    loop {
        if let Err(err) = run_host_once(&args).await {
            if err.to_string().contains("globally paused") {
                return Err(err);
            }
            eprintln!(
                "{}",
                serde_json::json!({
                    "event": "host_session_ended_restarting",
                    "reason": err.to_string(),
                })
            );
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
}

#[cfg(target_os = "linux")]
async fn run_host_once(args: &HostArgs) -> Result<()> {
    let id_path = args
        .identity_file
        .clone()
        .unwrap_or_else(|| default_identity_path("host"));
    let host_key = load_or_create_identity(&id_path)?;
    let host_fp_hex = ed25519_fingerprint_hex(&host_key.verifying_key());

    let expected_peer_fp = match (&args.allow_peer_fp, args.accept_any_once) {
        (Some(fp), _) => Some(parse_fingerprint_hex(fp)?),
        (None, true) => None,
        (None, false) => {
            bail!("refusing to accept unpinned peer: pass --allow-peer-fp <hex> or --accept-any-once")
        }
    };

    let policy_path = args.policy_file.clone().unwrap_or_else(default_policy_path);
    let mut access_store = load_or_init_policy(&policy_path)?;
    if access_store.global_paused {
        eprintln!(
            "{}",
            serde_json::json!({
                "event": "access_denied",
                "reason": "HostPolicyPaused",
            })
        );
        bail!("host policy is globally paused");
    }

    let token_path = args
        .token_file
        .clone()
        .unwrap_or_else(PortalTokenStore::default_path);
    let portal = open_portal_session(PortalSessionOptions {
        target: PortalPersistTarget::RemoteDesktop,
        token_file: token_path,
        allow_persist: true,
        allow_multiple: true,
        response_timeout: Duration::from_secs(120),
    })
    .await?;
    let descriptors = build_stream_descriptors(&portal.report.streams);
    if descriptors.is_empty() {
        portal.close().await;
        bail!("portal returned no streams");
    }

    let (stream, scene) = if let Some(addr) = &args.listen {
        let listener = TcpListener::bind(addr).await?;
        let bound_addr = listener.local_addr()?.to_string();
        eprintln!(
            "{}",
            serde_json::json!({
                "role": "host",
                "listening": bound_addr,
                "host_fp": host_fp_hex,
                "streams": descriptors.len(),
            })
        );
        let (tcp, _) = listener.accept().await?;
        let _ = tcp.set_nodelay(true);
        (tcp, SceneKind::LanDirect)
    } else if let (Some(hbbs), Some(host_id), Some(relay), Some(relay_key)) =
        (&args.hbbs, &args.id, &args.relay, &args.relay_key)
    {
        let client = HbbsClient::new(RelayConfig {
            rendezvous_addr: hbbs.clone(),
            relay_addr: relay.clone(),
            server_public_key: relay_key.clone(),
            timeout: Duration::from_secs(10),
        });
        let host_uuid = uuid::Uuid::new_v4().as_bytes().to_vec();
        let host_pk = host_key.verifying_key().to_bytes();
        eprintln!(
            "{}",
            serde_json::json!({
                "role": "host",
                "mode": "hbbs-auto",
                "hbbs": hbbs,
                "id": host_id,
                "relay": relay,
                "host_fp": host_fp_hex,
                "streams": descriptors.len(),
            })
        );
        let wait_for_peer = Duration::from_secs(args.wait_secs);
        let (_uuid, tcp) = client
            .host_register_and_accept_relay(host_id, &host_uuid, &host_pk, wait_for_peer)
            .await?;
        (tcp, SceneKind::Relay)
    } else if let (Some(relay), Some(relay_key), Some(uuid)) =
        (&args.relay, &args.relay_key, &args.session_uuid)
    {
        let client = HbbsClient::new(RelayConfig {
            rendezvous_addr: String::new(),
            relay_addr: relay.clone(),
            server_public_key: relay_key.clone(),
            timeout: Duration::from_secs(10),
        });
        eprintln!(
            "{}",
            serde_json::json!({
                "role": "host",
                "relay": relay,
                "session_uuid": uuid,
                "host_fp": host_fp_hex,
                "streams": descriptors.len(),
            })
        );
        let tcp = client.join_hbbr_public(uuid).await?;
        (tcp, SceneKind::Relay)
    } else {
        portal.close().await;
        bail!("specify either --listen <addr> or --relay <addr> --relay-key <pub> --session-uuid <uuid>");
    };

    let wait = Duration::from_secs(15);
    let mut ch = match handshake_responder(stream, &host_key, expected_peer_fp.as_ref(), wait).await {
        Ok(c) => c,
        Err(err) => {
            portal.close().await;
            return Err(err.into());
        }
    };

    if let Some(required_pw) = args.password.as_deref().filter(|s| !s.is_empty()) {
        let auth_msg = recv_msg(&mut ch, Duration::from_secs(10)).await;
        let ok = matches!(
            auth_msg,
            Ok(SessionMessage::AuthRequest { ref password, .. }) if password.trim() == required_pw.trim()
        );
        if !ok {
            let _ = send_msg(
                &mut ch,
                &SessionMessage::AuthFailed {
                    reason: "访问密码错误".into(),
                },
            )
            .await;
            portal.close().await;
            bail!("access denied: invalid password");
        }
    }

    let peer_fp_hex = ch.peer.fingerprint_hex();
    // Reload persisted policy right after handshake in case it changed while waiting for the peer.
    access_store = load_or_init_policy(&policy_path)?;
    if access_store.global_paused {
        let _ = send_msg(
            &mut ch,
            &SessionMessage::RevokeNotice {
                reason: "host policy paused".into(),
            },
        )
        .await;
        eprintln!(
            "{}",
            serde_json::json!({
                "event": "access_denied",
                "reason": "HostPolicyPaused",
            })
        );
        portal.close().await;
        bail!("host policy is globally paused");
    }
    if access_store.grants.iter().any(|g| {
        g.controller_key_fp.eq_ignore_ascii_case(&peer_fp_hex)
            && matches!(g.state, GrantState::Revoked | GrantState::Paused)
    }) {
        let _ = send_msg(
            &mut ch,
            &SessionMessage::RevokeNotice {
                reason: "grant revoked".into(),
            },
        )
        .await;
        eprintln!(
            "{}",
            serde_json::json!({
                "event": "access_denied",
                "reason": "GrantRevoked",
                "peer_fp": peer_fp_hex,
            })
        );
        portal.close().await;
        bail!("access denied: controller grant is revoked");
    }

    let now_ms = now_epoch_ms();
    let mut scopes = BTreeSet::new();
    for d in &descriptors {
        scopes.insert(Capability::ViewDisplay(d.mapping_id.clone()));
    }
    if args.allow_input {
        scopes.insert(Capability::Input);
        scopes.insert(Capability::ClipboardRead);
        scopes.insert(Capability::ClipboardWrite);
    }
    let grant_id = format!("session-{}", &peer_fp_hex[..peer_fp_hex.len().min(12)]);
    let grant = access_store.upsert_grant(
        GrantRecord {
            grant_id,
            controller_key_fp: peer_fp_hex.clone(),
            host_key_fp: host_fp_hex.clone(),
            target_os_user: std::env::var("USER").unwrap_or_else(|_| "unknown".into()),
            scopes: scopes.clone(),
            allowed_scenes: [SceneKind::LanDirect, SceneKind::Relay]
                .into_iter()
                .collect(),
            created_at_ms: now_ms,
            expires_at_ms: None,
            state: GrantState::Active,
            policy_version: 0,
        },
        now_ms,
    );
    access_store.save_atomic(&policy_path)?;
    let ctx = EvalContext {
        global_paused: access_store.global_paused,
        current_policy_version: access_store.policy_version,
        local_policy_ceiling: scopes.clone(),
        os_capabilities: scopes.clone(),
        negotiated_capabilities: scopes.clone(),
        grant: Some(grant),
    };
    let decision = evaluate_effective_permissions(
        &AccessRequest {
            requested: scopes,
            mode: SessionMode::PersonalUnattended,
            scene,
            peer_verified: true,
            controller_key_fp: peer_fp_hex,
            host_key_fp: host_fp_hex,
            target_os_user: std::env::var("USER").unwrap_or_else(|_| "unknown".into()),
            now_ms,
        },
        &ctx,
    );
    let can_input = decision.allowed.contains(&Capability::Input);
    let mut active_idx = args.initial_stream.min(descriptors.len() - 1);
    let mut input = portal.input_controller();

    send_msg(
        &mut ch,
        &SessionMessage::HostReady {
            streams: descriptors.clone(),
            active_stream_index: active_idx as u32,
            can_input,
        },
    )
    .await?;

    let mut encoder = ExactTileEncoder::new();
    #[cfg(feature = "h264")]
    let mut h264_encoder = H264Encoder::default();
    let mut media_mode = MediaMode::Auto;
    let mut last_was_motion = false;
    let mut last_motion_at: Option<Instant> = None;
    let mut last_motion_frame: Option<ciri_platform::capture::LiveFrame> = None;
    let mut small_motion_streak: u32 = 0;
    let mut force_settle = false;
    let mut epoch: u64 = 1;
    let mut seq: u64 = 0;
    let mut sent_frames: u32 = 0;
    let mut frame_in_flight = false;
    let mut force_send_last_good = false;
    let mut last_frame_sent_at = Instant::now();
    // Single PipeWire connection/thread for all granted monitors (never dup() pipewire_fd across threads).
    let pw_fd = portal.pipewire_fd.as_fd().try_clone_to_owned()?;
    let node_ids: Vec<u32> = descriptors.iter().map(|d| d.node_id).collect();
    let capture = MultiPipeWireCapture::start(pw_fd, node_ids, active_idx)?;
    let mut tick = tokio::time::interval(Duration::from_millis(4));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_policy_check = Instant::now();

    let mut ch_closed = false;
    while !ch_closed && (args.max_frames == 0 || sent_frames < args.max_frames || frame_in_flight) {
        tokio::select! {
            biased;
            msg_res = recv_msg(&mut ch, wait) => {
                match msg_res {
                    Ok(SessionMessage::AckFrame {
                        epoch: ack_ep,
                        seq: ack_seq,
                    }) => {
                        encoder.ack_seq(ack_ep, ack_seq);
                        frame_in_flight = false;
                        if args.max_frames > 0 && sent_frames >= args.max_frames {
                            break;
                        }
                    }
                    Ok(SessionMessage::NeedFull) => {
                        encoder.reset_baseline();
                        #[cfg(feature = "h264")]
                        h264_encoder.reset();
                        last_was_motion = false;
                        last_motion_at = None;
                        last_motion_frame = None;
                        small_motion_streak = 0;
                        force_settle = true;
                        epoch += 1;
                        frame_in_flight = false;
                        force_send_last_good = true;
                    }
                    Ok(SessionMessage::SetMediaMode { mode }) => {
                        media_mode = mode;
                        frame_in_flight = false;
                        force_send_last_good = true;
                        match mode {
                            MediaMode::Exact => {
                                encoder.reset_baseline();
                                last_was_motion = false;
                                last_motion_at = None;
                                last_motion_frame = None;
                                small_motion_streak = 0;
                                force_settle = false;
                                epoch += 1;
                            }
                            MediaMode::Motion => {
                                #[cfg(feature = "h264")]
                                h264_encoder.request_keyframe();
                                force_settle = false;
                            }
                            MediaMode::Auto => {
                                #[cfg(feature = "h264")]
                                h264_encoder.request_keyframe();
                                last_was_motion = true;
                                last_motion_at = Some(Instant::now());
                                force_settle = false;
                            }
                        }
                    }
                    Ok(SessionMessage::SetMaxEdge { max_edge }) => {
                        #[cfg(feature = "h264")]
                        h264_encoder.set_max_edge(max_edge);
                        #[cfg(not(feature = "h264"))]
                        let _ = max_edge;
                        if media_mode != MediaMode::Exact {
                            last_was_motion = true;
                            last_motion_at = Some(Instant::now());
                        }
                        frame_in_flight = false;
                        force_send_last_good = true;
                    }
                    Ok(SessionMessage::RequestStream { stream_index }) => {
                        if let Some(next) = (stream_index as usize)
                            .lt(&descriptors.len())
                            .then_some(stream_index as usize)
                        {
                            if next != active_idx {
                                active_idx = next;
                                capture.set_active(active_idx);
                            }
                            encoder.reset_baseline();
                            #[cfg(feature = "h264")]
                            h264_encoder.reset();
                            last_was_motion = false;
                            last_motion_at = None;
                            last_motion_frame = None;
                            small_motion_streak = 0;
                            force_settle = false;
                            epoch += 1;
                            frame_in_flight = false;
                            force_send_last_good = true;
                        }
                    }
                    Ok(SessionMessage::PointerAbs {
                        stream_node_id,
                        x,
                        y,
                    }) if can_input => {
                        let size = descriptors
                            .iter()
                            .find(|d| d.node_id == stream_node_id)
                            .map(|d| (d.width as i32, d.height as i32));
                        let _ = input.move_pointer_absolute(stream_node_id, x, y, size).await;
                    }
                    Ok(SessionMessage::PointerButton { button, down }) if can_input => {
                        let _ = input.pointer_button(button, down).await;
                    }
                    Ok(SessionMessage::PointerAxis { dx, dy }) if can_input => {
                        let _ = input.pointer_axis(dx, dy).await;
                    }
                    Ok(SessionMessage::KeySym { keysym, down }) if can_input => {
                        let _ = input.keyboard_keysym(keysym, down).await;
                    }
                    Ok(SessionMessage::ReleaseAllInput) if can_input => {
                        input.release_all().await;
                    }
                    Ok(SessionMessage::ClipboardText { text }) => {
                        if !decision.allowed.contains(&Capability::ClipboardWrite) {
                            let _ = send_msg(
                                &mut ch,
                                &SessionMessage::FileTransferAck {
                                    transfer_id: 0,
                                    ok: false,
                                    detail: "剪贴板写入被宿主安全策略拒绝".into(),
                                },
                            )
                            .await;
                        } else {
                            let res = tokio::task::spawn_blocking(move || {
                                write_host_clipboard_blocking(&text)
                            })
                            .await
                            .unwrap_or_else(|e| Err(anyhow::anyhow!("{e}")));
                            let (ok, detail) = match res {
                                Ok(()) => (true, "已将文本写入远端剪贴板".into()),
                                Err(err) => (false, format!("写入远端剪贴板失败: {err}")),
                            };
                            let _ = send_msg(
                                &mut ch,
                                &SessionMessage::FileTransferAck {
                                    transfer_id: 0,
                                    ok,
                                    detail,
                                },
                            )
                            .await;
                        }
                    }
                    Ok(SessionMessage::ClipboardPullReq) => {
                        if !decision.allowed.contains(&Capability::ClipboardRead) {
                            let _ = send_msg(
                                &mut ch,
                                &SessionMessage::FileTransferAck {
                                    transfer_id: 0,
                                    ok: false,
                                    detail: "剪贴板读取被宿主安全策略拒绝".into(),
                                },
                            )
                            .await;
                        } else {
                            let res = tokio::task::spawn_blocking(read_host_clipboard_blocking)
                                .await
                                .unwrap_or_else(|e| Err(anyhow::anyhow!("{e}")));
                            match res {
                                Ok(text) => {
                                    let _ =
                                        send_msg(&mut ch, &SessionMessage::ClipboardText { text })
                                            .await;
                                }
                                Err(err) => {
                                    let _ = send_msg(
                                        &mut ch,
                                        &SessionMessage::FileTransferAck {
                                            transfer_id: 0,
                                            ok: false,
                                            detail: format!("读取远端剪贴板失败: {err}"),
                                        },
                                    )
                                    .await;
                                }
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(err) => {
                        // Do not drop an interactive session simply because the user stared at a static desktop.
                        if args.max_frames == 0
                            && matches!(err.downcast_ref::<SecureError>(), Some(SecureError::Timeout))
                        {
                            continue;
                        }
                        eprintln!(
                            "{}",
                            serde_json::json!({
                                "event": "peer_disconnected",
                                "sent_frames": sent_frames,
                                "reason": err.to_string(),
                            })
                        );
                        ch_closed = true;
                    }
                }
            }
            _ = tick.tick() => {
                if last_policy_check.elapsed() >= Duration::from_millis(200) {
                    last_policy_check = Instant::now();
                    let latest_store = load_or_init_policy(&policy_path)?;
                    if !latest_store.is_decision_still_valid(&decision, now_epoch_ms()) {
                        let reason = if latest_store.global_paused {
                            "host policy paused"
                        } else {
                            "grant revoked"
                        };
                        eprintln!(
                            "{}",
                            serde_json::json!({
                                "event": "session_revoked",
                                "sent_frames": sent_frames,
                                "reason": reason,
                            })
                        );
                        let _ = send_msg(
                            &mut ch,
                            &SessionMessage::RevokeNotice {
                                reason: reason.into(),
                            },
                        )
                        .await;
                        break;
                    }
                }
                if frame_in_flight || (args.max_frames > 0 && sent_frames >= args.max_frames) {
                    continue;
                }
                let desc = &descriptors[active_idx];
                if !decision
                    .allowed
                    .contains(&Capability::ViewDisplay(desc.mapping_id.clone()))
                {
                    break;
                }
                let mut settle_now = false;
                let captured = if let Some(f) = capture.try_take_latest(active_idx)? {
                    force_send_last_good = false;
                    f
                } else if force_send_last_good {
                    let Some(f) = capture.last_good(active_idx)? else {
                        continue;
                    };
                    force_send_last_good = false;
                    f
                } else if last_was_motion
                    && (force_settle
                        || (media_mode == MediaMode::Auto
                            && last_motion_at
                                .is_some_and(|t| t.elapsed() >= Duration::from_millis(200))))
                {
                    let Some(f) = last_motion_frame.take() else {
                        last_was_motion = false;
                        small_motion_streak = 0;
                        force_settle = false;
                        continue;
                    };
                    settle_now = true;
                    force_settle = false;
                    f
                } else if (args.max_frames > 0 || media_mode == MediaMode::Exact)
                    && last_frame_sent_at.elapsed() >= Duration::from_millis(250)
                {
                    // Static desktop keepalive: keeps hbbr/NAT warm and prevents finite CLI tests from stalling.
                    let Some(f) = capture.last_good(active_idx)? else {
                        continue;
                    };
                    f
                } else {
                    continue;
                };
                // Re-check policy immediately before emitting a frame so revocation cannot leak another frame.
                let latest_store = load_or_init_policy(&policy_path)?;
                if !latest_store.is_decision_still_valid(&decision, now_epoch_ms()) {
                    let reason = if latest_store.global_paused {
                        "host policy paused"
                    } else {
                        "grant revoked"
                    };
                    eprintln!(
                        "{}",
                        serde_json::json!({
                            "event": "session_revoked",
                            "sent_frames": sent_frames,
                            "reason": reason,
                        })
                    );
                    let _ = send_msg(
                        &mut ch,
                        &SessionMessage::RevokeNotice {
                            reason: reason.into(),
                        },
                    )
                    .await;
                    break;
                }

                // Decide between fast ½× Motion JPEG and bit-exact RGB24 tiles.
                let captured_rgb = captured.to_rgb24()?;
                let send_motion = if settle_now || media_mode == MediaMode::Exact {
                    false
                } else if media_mode == MediaMode::Motion {
                    true
                } else if last_was_motion {
                    // If motion calmed down to small cursor/text edits for a few frames, settle back to exact 4K.
                    let is_small = last_motion_frame.as_ref().is_some_and(|prev| {
                        prev.width == captured.width
                            && prev.height == captured.height
                            && prev.to_rgb24().ok().is_some_and(|prev_rgb| {
                                ciri_media::motion::count_dirty_tiles_raw(
                                    &prev_rgb,
                                    &captured_rgb,
                                    captured.width,
                                    captured.height,
                                    MOTION_DIRTY_TILE_THRESHOLD,
                                ) < MOTION_DIRTY_TILE_THRESHOLD
                            })
                    });
                    if is_small {
                        small_motion_streak = small_motion_streak.saturating_add(1);
                    } else {
                        small_motion_streak = 0;
                    }
                    if small_motion_streak >= 3 {
                        settle_now = true;
                        small_motion_streak = 0;
                        false
                    } else {
                        true
                    }
                } else {
                    match encoder.count_dirty_tiles_capped(
                        epoch,
                        &desc.mapping_id,
                        captured.width,
                        captured.height,
                        &captured_rgb,
                        MOTION_DIRTY_TILE_THRESHOLD,
                    ) {
                        None => true,
                        Some(0) => continue,
                        Some(n) => n >= MOTION_DIRTY_TILE_THRESHOLD,
                    }
                };

                seq += 1;
                if send_motion {
                    let t_enc = Instant::now();
                    #[cfg(feature = "h264")]
                    let (msg, coded_w, coded_h, wire_len, codec_tag) = {
                        if !last_was_motion {
                            h264_encoder.request_keyframe();
                        }
                        let hf = h264_encoder.encode(
                            &captured_rgb,
                            captured.width,
                            captured.height,
                            true,
                        )?;
                        let len = hf.annex_b.len();
                        let w = hf.width;
                        let h = hf.height;
                        let tag = if hf.is_keyframe { "H264-I" } else { "H264-P" };
                        let m = SessionMessage::H264Frame {
                            epoch,
                            seq,
                            captured_at_ms: captured.captured_at_ms,
                            display_id: desc.mapping_id.clone(),
                            orig_width: captured.width,
                            orig_height: captured.height,
                            coded_width: w,
                            coded_height: h,
                            is_keyframe: hf.is_keyframe,
                            annex_b: hf.annex_b,
                        };
                        (m, w, h, len, tag)
                    };
                    #[cfg(not(feature = "h264"))]
                    let (msg, coded_w, coded_h, wire_len, codec_tag) = {
                        let mf = encode_motion_jpeg(
                            &captured_rgb,
                            captured.width,
                            captured.height,
                            true,
                            MOTION_DEFAULT_QUALITY,
                        )?;
                        let len = mf.jpeg.len();
                        let w = mf.width;
                        let h = mf.height;
                        let m = SessionMessage::MotionFrame {
                            epoch,
                            seq,
                            display_id: desc.mapping_id.clone(),
                            orig_width: captured.width,
                            orig_height: captured.height,
                            jpeg_width: w,
                            jpeg_height: h,
                            jpeg: mf.jpeg,
                        };
                        (m, w, h, len, "MJPEG")
                    };
                    let enc_ms = t_enc.elapsed().as_millis();
                    let t_send = Instant::now();
                    if let Err(err) = send_msg(&mut ch, &msg).await {
                        if is_peer_disconnect(&err) {
                            eprintln!(
                                "{}",
                                serde_json::json!({
                                    "event": "peer_disconnected",
                                    "sent_frames": sent_frames,
                                    "reason": err.to_string(),
                                })
                            );
                            break;
                        }
                        capture.stop();
                        input.release_all().await;
                        portal.close().await;
                        return Err(err);
                    }
                    if std::env::var_os("ZR_TIMING").is_some() {
                        eprintln!(
                            "[lf-host] seq={} {} {} {}x{} {}B enc={}ms send={}ms",
                            seq,
                            desc.mapping_id,
                            codec_tag,
                            coded_w,
                            coded_h,
                            wire_len,
                            enc_ms,
                            t_send.elapsed().as_millis()
                        );
                    }
                    last_was_motion = true;
                    last_motion_at = Some(Instant::now());
                    last_motion_frame = Some(captured);
                    sent_frames += 1;
                    last_frame_sent_at = Instant::now();
                    frame_in_flight = true;
                    continue;
                }

                if settle_now {
                    encoder.reset_baseline();
                    epoch += 1;
                }
                let frame = ExactFrame {
                    epoch,
                    seq,
                    display_id: desc.mapping_id.clone(),
                    width: captured.width,
                    height: captured.height,
                    rgb24: captured_rgb,
                };
                let t_enc = Instant::now();
                let packets = encoder.encode(&frame)?;
                let enc_ms = t_enc.elapsed().as_millis();
                let mut encoded_records = Vec::with_capacity(packets.len());
                for pkt in packets {
                    encoded_records.push(SessionMessage::Exact(pkt).encode()?);
                }
                let t_send = Instant::now();
                if let Err(err) = ch.send_batch(&encoded_records).await {
                    let err: anyhow::Error = err.into();
                    if is_peer_disconnect(&err) {
                        eprintln!(
                            "{}",
                            serde_json::json!({
                                "event": "peer_disconnected",
                                "sent_frames": sent_frames,
                                "reason": err.to_string(),
                            })
                        );
                        break;
                    }
                    capture.stop();
                    input.release_all().await;
                    portal.close().await;
                    return Err(err);
                }
                if (enc_ms >= 10 || t_send.elapsed().as_millis() >= 10)
                    && std::env::var_os("ZR_TIMING").is_some()
                {
                    eprintln!(
                        "[lf-host] seq={} {} EXACT{} tiles={} enc={}ms send={}ms",
                        seq,
                        desc.mapping_id,
                        if settle_now { "(settle)" } else { "" },
                        encoded_records.len().saturating_sub(2),
                        enc_ms,
                        t_send.elapsed().as_millis()
                    );
                }
                last_was_motion = false;
                last_motion_at = None;
                last_motion_frame = None;
                small_motion_streak = 0;
                sent_frames += 1;
                last_frame_sent_at = Instant::now();
                frame_in_flight = true;
            }
        }
    }

    capture.stop();
    input.release_all().await;
    portal.close().await;
    Ok(())
}

#[cfg(target_os = "linux")]
fn read_host_clipboard_blocking() -> Result<String> {
    if let Ok(out) = std::process::Command::new("wl-paste")
        .arg("--no-newline")
        .output()
    {
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
    }
    let out = std::process::Command::new("xclip")
        .args(["-o", "-selection", "clipboard"])
        .output()
        .context("clipboard read requires wl-paste or xclip")?;
    if !out.status.success() {
        bail!("clipboard is empty or unreadable");
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(target_os = "linux")]
fn write_host_clipboard_blocking(text: &str) -> Result<()> {
    if let Ok(mut child) = std::process::Command::new("wl-copy")
        .stdin(std::process::Stdio::piped())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        if child.wait().is_ok_and(|s| s.success()) {
            return Ok(());
        }
    }
    let mut child = std::process::Command::new("xclip")
        .args(["-i", "-selection", "clipboard"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .context("clipboard write requires wl-copy or xclip")?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes())?;
    }
    let status = child.wait()?;
    if !status.success() {
        bail!("xclip write failed");
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub async fn run_host(args: HostArgs) -> Result<()> {
    let HostArgs {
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
    } = args;
    let mode = if listen.is_some() {
        "direct"
    } else if hbbs.is_some() || id.is_some() {
        "hbbs"
    } else if relay.is_some() || relay_key.is_some() || session_uuid.is_some() {
        "relay"
    } else {
        "unspecified"
    };
    let _ = (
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
    );
    bail!(
        "host capture/input (mode={mode}) is not yet implemented for {}; controller/connect mode is supported",
        std::env::consts::OS
    )
}

fn write_viewer_json(out: &mut impl Write, val: &serde_json::Value) -> Result<()> {
    let payload = serde_json::to_vec(val)?;
    out.write_all(&[1u8])?;
    out.write_all(&(payload.len() as u32).to_le_bytes())?;
    out.write_all(&payload)?;
    out.flush()?;
    Ok(())
}

fn write_viewer_rgba(
    out: &mut impl Write,
    stream_idx: u32,
    width: u32,
    height: u32,
    rgb24: &[u8],
    rgba_buf: &mut Vec<u8>,
) -> Result<usize> {
    let pixels = (width as usize).saturating_mul(height as usize);
    let rgba_len = pixels.saturating_mul(4);
    rgba_buf.resize(rgba_len, 255);
    for i in 0..pixels {
        rgba_buf[i * 4] = rgb24[i * 3];
        rgba_buf[i * 4 + 1] = rgb24[i * 3 + 1];
        rgba_buf[i * 4 + 2] = rgb24[i * 3 + 2];
        rgba_buf[i * 4 + 3] = 255;
    }
    let header_len = 16usize;
    let total_len = header_len.saturating_add(rgba_len);
    out.write_all(&[2u8])?;
    out.write_all(&(total_len as u32).to_le_bytes())?;
    out.write_all(&width.to_le_bytes())?;
    out.write_all(&height.to_le_bytes())?;
    out.write_all(&stream_idx.to_le_bytes())?;
    out.write_all(&(rgba_len as u32).to_le_bytes())?;
    out.write_all(&rgba_buf[..rgba_len])?;
    out.flush()?;
    Ok(5 + total_len)
}

fn write_viewer_rgba_tiles(
    out: &mut impl Write,
    stream_idx: u32,
    width: u32,
    height: u32,
    rgb24: &[u8],
    rects: &[TileRect],
    tile_rgba_buf: &mut Vec<u8>,
) -> Result<usize> {
    let mut total_len = 16usize;
    for r in rects {
        let len = (r.width as usize)
            .saturating_mul(r.height as usize)
            .saturating_mul(4);
        total_len = total_len.saturating_add(20).saturating_add(len);
    }
    out.write_all(&[3u8])?;
    out.write_all(&(total_len as u32).to_le_bytes())?;
    out.write_all(&width.to_le_bytes())?;
    out.write_all(&height.to_le_bytes())?;
    out.write_all(&stream_idx.to_le_bytes())?;
    out.write_all(&(rects.len() as u32).to_le_bytes())?;

    let frame_stride = (width as usize).saturating_mul(3);
    for r in rects {
        let rw = r.width as usize;
        let rh = r.height as usize;
        let rgba_len = rw.saturating_mul(rh).saturating_mul(4);
        tile_rgba_buf.resize(rgba_len, 255);
        for dy in 0..rh {
            let src_row = (r.y as usize + dy) * frame_stride + (r.x as usize) * 3;
            let dst_row = dy * rw * 4;
            for dx in 0..rw {
                let s = src_row + dx * 3;
                let d = dst_row + dx * 4;
                tile_rgba_buf[d] = rgb24[s];
                tile_rgba_buf[d + 1] = rgb24[s + 1];
                tile_rgba_buf[d + 2] = rgb24[s + 2];
                tile_rgba_buf[d + 3] = 255;
            }
        }
        out.write_all(&r.x.to_le_bytes())?;
        out.write_all(&r.y.to_le_bytes())?;
        out.write_all(&r.width.to_le_bytes())?;
        out.write_all(&r.height.to_le_bytes())?;
        out.write_all(&(rgba_len as u32).to_le_bytes())?;
        out.write_all(&tile_rgba_buf[..rgba_len])?;
    }
    out.flush()?;
    Ok(5 + total_len)
}

fn write_viewer_jpeg(
    out: &mut impl Write,
    stream_idx: u32,
    orig_width: u32,
    orig_height: u32,
    jpeg: &[u8],
) -> Result<usize> {
    let jpeg_len = jpeg.len();
    let total_len = 16usize.saturating_add(jpeg_len);
    out.write_all(&[4u8])?;
    out.write_all(&(total_len as u32).to_le_bytes())?;
    out.write_all(&orig_width.to_le_bytes())?;
    out.write_all(&orig_height.to_le_bytes())?;
    out.write_all(&stream_idx.to_le_bytes())?;
    out.write_all(&(jpeg_len as u32).to_le_bytes())?;
    out.write_all(jpeg)?;
    out.flush()?;
    Ok(5 + total_len)
}

pub async fn run_connect(args: ConnectArgs) -> Result<()> {
    let id_path = args
        .identity_file
        .unwrap_or_else(|| default_identity_path("controller"));
    let ctrl_key = load_or_create_identity(&id_path)?;
    let expected_host_fp = parse_fingerprint_hex(&args.peer_fp)?;

    let stream = if let Some(addr) = &args.direct {
        let tcp = TcpStream::connect(addr)
            .await
            .with_context(|| format!("connect direct {addr}"))?;
        let _ = tcp.set_nodelay(true);
        tcp
    } else if let (Some(hbbs), Some(peer_id), Some(relay), Some(relay_key)) =
        (&args.hbbs, &args.peer_id, &args.relay, &args.relay_key)
    {
        let client = HbbsClient::new(RelayConfig {
            rendezvous_addr: hbbs.clone(),
            relay_addr: relay.clone(),
            server_public_key: relay_key.clone(),
            timeout: Duration::from_secs(10),
        });
        let (_uuid, tcp) = client.controller_request_relay(peer_id).await?;
        tcp
    } else if let (Some(relay), Some(relay_key), Some(uuid)) =
        (&args.relay, &args.relay_key, &args.session_uuid)
    {
        let client = HbbsClient::new(RelayConfig {
            rendezvous_addr: String::new(),
            relay_addr: relay.clone(),
            server_public_key: relay_key.clone(),
            timeout: Duration::from_secs(10),
        });
        client.join_hbbr_public(uuid).await?
    } else {
        bail!("specify either --direct <addr> or --relay <addr> --relay-key <pub> --session-uuid <uuid>");
    };

    let wait = Duration::from_secs(20);
    let mut ch = handshake_initiator(stream, &ctrl_key, Some(&expected_host_fp), wait).await?;
    let ready = recv_msg(&mut ch, wait).await?;
    let (streams, active_stream_index, can_input) = match ready {
        SessionMessage::HostReady {
            streams,
            active_stream_index,
            can_input,
        } => (streams, active_stream_index, can_input),
        other => bail!("expected HostReady, got {other:?}"),
    };

    // Dual-mode for interactive viewer; exact-only by default for CLI bit-exact verification.
    let initial_mode = args.mode.unwrap_or(if args.viewer_stream {
        WireMediaMode::Auto
    } else {
        WireMediaMode::Exact
    });
    send_msg(&mut ch, &SessionMessage::SetMediaMode { mode: initial_mode }).await?;

    let mut decoder = ExactTileDecoder::new();
    #[cfg(feature = "h264")]
    let mut h264_decoder = H264Decoder::new()?;
    let mut frame_reports = Vec::new();
    let mut switched = false;
    let mut current_stream_idx = active_stream_index;
    let mut rgba_buf = Vec::new();

    // Optional binary viewer stream over stdout + JSONL commands over stdin (used by Flutter shell).
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::channel::<serde_json::Value>(64);
    if args.viewer_stream {
        std::thread::spawn(move || {
            let stdin = io::stdin();
            for line in stdin.lock().lines().map_while(Result::ok) {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
                    if cmd_tx.blocking_send(val).is_err() {
                        break;
                    }
                }
            }
        });
        let mut stdout = io::stdout().lock();
        write_viewer_json(
            &mut stdout,
            &serde_json::json!({
                "kind": "host_ready",
                "peer_fp": ch.peer.fingerprint_hex(),
                "can_input": can_input,
                "active_stream_index": active_stream_index,
                "streams": streams.iter().map(|s| serde_json::json!({
                    "index": s.index,
                    "node_id": s.node_id,
                    "mapping_id": s.mapping_id,
                    "width": s.width,
                    "height": s.height,
                    "pos_x": s.pos_x,
                    "pos_y": s.pos_y,
                })).collect::<Vec<_>>(),
            }),
        )?;
    }

    let mut received: u32 = 0;
    if args.viewer_stream {
        let mut frame_t0: Option<Instant> = None;
        let mut tile_count = 0u32;
        let mut wire_bytes = 0usize;
        let mut is_full = false;
        let mut should_stop = false;

        while !should_stop && (args.frames == 0 || received < args.frames) {
            tokio::select! {
                biased;
                maybe_cmd = cmd_rx.recv() => {
                    let Some(cmd) = maybe_cmd else {
                        break;
                    };
                    match cmd.get("cmd").and_then(|v| v.as_str()) {
                        Some("stop") => {
                            should_stop = true;
                        }
                        Some("switch_stream") => {
                            if let Some(idx) = cmd.get("index").and_then(|v| v.as_u64()) {
                                current_stream_idx = idx as u32;
                                frame_t0 = Some(Instant::now());
                                tile_count = 0;
                                wire_bytes = 0;
                                is_full = false;
                                send_msg(
                                    &mut ch,
                                    &SessionMessage::RequestStream {
                                        stream_index: idx as u32,
                                    },
                                )
                                .await?;
                            }
                        }
                        Some("set_mode") => {
                            let mode = match cmd.get("mode").and_then(|v| v.as_str()) {
                                Some("exact") => WireMediaMode::Exact,
                                Some("motion") => WireMediaMode::Motion,
                                _ => WireMediaMode::Auto,
                            };
                            send_msg(&mut ch, &SessionMessage::SetMediaMode { mode }).await?;
                        }
                        Some("pointer_abs") => {
                            if let (Some(node), Some(x), Some(y)) = (
                                cmd.get("node_id").and_then(|v| v.as_u64()),
                                cmd.get("x").and_then(|v| v.as_f64()),
                                cmd.get("y").and_then(|v| v.as_f64()),
                            ) {
                                let _ = send_msg(
                                    &mut ch,
                                    &SessionMessage::PointerAbs {
                                        stream_node_id: node as u32,
                                        x,
                                        y,
                                    },
                                )
                                .await;
                            }
                        }
                        Some("pointer_btn") => {
                            if let (Some(btn), Some(down)) = (
                                cmd.get("button").and_then(|v| v.as_i64()),
                                cmd.get("down").and_then(|v| v.as_bool()),
                            ) {
                                let _ = send_msg(
                                    &mut ch,
                                    &SessionMessage::PointerButton {
                                        button: btn as i32,
                                        down,
                                    },
                                )
                                .await;
                            }
                        }
                        Some("keysym") => {
                            if let (Some(ks), Some(down)) = (
                                cmd.get("keysym").and_then(|v| v.as_i64()),
                                cmd.get("down").and_then(|v| v.as_bool()),
                            ) {
                                let _ = send_msg(
                                    &mut ch,
                                    &SessionMessage::KeySym {
                                        keysym: ks as i32,
                                        down,
                                    },
                                )
                                .await;
                            }
                        }
                        _ => {}
                    }
                }
                msg_res = recv_msg(&mut ch, wait) => {
                    let msg = match msg_res {
                        Ok(m) => m,
                        Err(err)
                            if args.frames == 0
                                && matches!(
                                    err.downcast_ref::<SecureError>(),
                                    Some(SecureError::Timeout)
                                ) =>
                        {
                            continue;
                        }
                        Err(err) => return Err(err),
                    };
                    match msg {
                        SessionMessage::Exact(pkt) => {
                            match &pkt {
                                ExactPacket::Begin(b) => {
                                    frame_t0 = Some(Instant::now());
                                    tile_count = 0;
                                    wire_bytes = 0;
                                    is_full = b.base_seq.is_none();
                                }
                                ExactPacket::Tile(t) => {
                                    tile_count += 1;
                                    wire_bytes += t.bytes.len();
                                }
                                ExactPacket::End(_) => {}
                            }
                            if let Some(frame) = decoder.apply(pkt)? {
                                let epoch = frame.epoch;
                                let seq = frame.seq;
                                let display_id = frame.display_id.clone();
                                let width = frame.width;
                                let height = frame.height;
                                let ms = frame_t0.take().map_or(0, |t| t.elapsed().as_millis());
                                received += 1;

                                // ACK immediately before writing to the local UI pipe so host capture overlaps with rendering.
                                send_msg(&mut ch, &SessionMessage::AckFrame { epoch, seq }).await?;

                                if let Some(front) = decoder.front() {
                                    if let Some(s) = streams.iter().find(|s| s.mapping_id == display_id) {
                                        current_stream_idx = s.index;
                                    }
                                    let mut stdout = io::stdout().lock();
                                    let pipe_bytes = if is_full {
                                        write_viewer_rgba(
                                            &mut stdout,
                                            current_stream_idx,
                                            width,
                                            height,
                                            &front.rgb24,
                                            &mut rgba_buf,
                                        )?
                                    } else {
                                        let dirty = decoder.last_dirty_rects();
                                        if dirty.is_empty() {
                                            0
                                        } else if dirty.len() > 1024 {
                                            write_viewer_rgba(
                                                &mut stdout,
                                                current_stream_idx,
                                                width,
                                                height,
                                                &front.rgb24,
                                                &mut rgba_buf,
                                            )?
                                        } else {
                                            write_viewer_rgba_tiles(
                                                &mut stdout,
                                                current_stream_idx,
                                                width,
                                                height,
                                                &front.rgb24,
                                                dirty,
                                                &mut rgba_buf,
                                            )?
                                        }
                                    };
                                    write_viewer_json(
                                        &mut stdout,
                                        &serde_json::json!({
                                            "kind": "frame_stats",
                                            "codec": "exact",
                                            "epoch": epoch,
                                            "seq": seq,
                                            "display": display_id,
                                            "stream_index": current_stream_idx,
                                            "width": width,
                                            "height": height,
                                            "is_full": is_full,
                                            "tiles": tile_count,
                                            "wire_bytes": wire_bytes,
                                            "pipe_bytes": pipe_bytes,
                                            "ms": ms,
                                        }),
                                    )?;
                                }
                            }
                        }
                        SessionMessage::MotionFrame {
                            epoch,
                            seq,
                            display_id,
                            orig_width,
                            orig_height,
                            jpeg_width,
                            jpeg_height,
                            jpeg,
                        } => {
                            let ms = frame_t0.take().map_or(0, |t| t.elapsed().as_millis());
                            received += 1;
                            send_msg(&mut ch, &SessionMessage::AckFrame { epoch, seq }).await?;
                            if let Some(s) = streams.iter().find(|s| s.mapping_id == display_id) {
                                current_stream_idx = s.index;
                            }
                            let mut stdout = io::stdout().lock();
                            let pipe_bytes = write_viewer_jpeg(
                                &mut stdout,
                                current_stream_idx,
                                orig_width,
                                orig_height,
                                &jpeg,
                            )?;
                            write_viewer_json(
                                &mut stdout,
                                &serde_json::json!({
                                    "kind": "frame_stats",
                                    "codec": "motion_jpeg",
                                    "epoch": epoch,
                                    "seq": seq,
                                    "display": display_id,
                                    "stream_index": current_stream_idx,
                                    "width": orig_width,
                                    "height": orig_height,
                                    "jpeg_width": jpeg_width,
                                    "jpeg_height": jpeg_height,
                                    "is_full": true,
                                    "tiles": 0,
                                    "wire_bytes": jpeg.len(),
                                    "pipe_bytes": pipe_bytes,
                                    "ms": ms,
                                }),
                            )?;
                        }
                        SessionMessage::H264Frame {
                            epoch,
                            seq,
                            captured_at_ms,
                            display_id,
                            orig_width,
                            orig_height,
                            coded_width,
                            coded_height,
                            is_keyframe,
                            annex_b,
                        } => {
                            let ms = frame_t0.take().map_or(0, |t| t.elapsed().as_millis());
                            received += 1;
                            send_msg(&mut ch, &SessionMessage::AckFrame { epoch, seq }).await?;
                            if let Some(s) = streams.iter().find(|s| s.mapping_id == display_id) {
                                current_stream_idx = s.index;
                            }
                            #[cfg(feature = "h264")]
                            let dec_ms = {
                                let t_d = Instant::now();
                                let _ = h264_decoder.decode_bgra(&annex_b)?;
                                t_d.elapsed().as_millis()
                            };
                            #[cfg(not(feature = "h264"))]
                            let dec_ms = 0u128;
                            let e2e_ms = crate::policy_cmd::now_epoch_ms().saturating_sub(captured_at_ms);
                            let mut stdout = io::stdout().lock();
                            write_viewer_json(
                                &mut stdout,
                                &serde_json::json!({
                                    "kind": "frame_stats",
                                    "codec": "h264",
                                    "epoch": epoch,
                                    "seq": seq,
                                    "display": display_id,
                                    "stream_index": current_stream_idx,
                                    "width": orig_width,
                                    "height": orig_height,
                                    "coded_width": coded_width,
                                    "coded_height": coded_height,
                                    "is_full": is_keyframe,
                                    "tiles": 0,
                                    "wire_bytes": annex_b.len(),
                                    "dec_ms": dec_ms,
                                    "e2e_ms": e2e_ms,
                                    "ms": ms,
                                }),
                            )?;
                        }
                        SessionMessage::RevokeNotice { reason } => {
                            let mut stdout = io::stdout().lock();
                            let _ = write_viewer_json(
                                &mut stdout,
                                &serde_json::json!({ "kind": "revoked", "reason": reason }),
                            );
                            bail!("session revoked by host: {reason}");
                        }
                        other => bail!("unexpected message while receiving frame: {other:?}"),
                    }
                }
            }
        }
    } else {
        while args.frames == 0 || received < args.frames {
            let t0 = Instant::now();
            let mut tile_count = 0u32;
            let mut wire_bytes = 0usize;
            let mut is_full = false;
            let mut codec_name = "exact";
            let mut e2e_ms = 0u64;

            let (epoch, seq, display_id, width, height, dec_ms) = loop {
                match recv_msg(&mut ch, wait).await? {
                    SessionMessage::Exact(pkt) => {
                        match &pkt {
                            ExactPacket::Begin(b) => is_full = b.base_seq.is_none(),
                            ExactPacket::Tile(t) => {
                                tile_count += 1;
                                wire_bytes += t.bytes.len();
                            }
                            ExactPacket::End(_) => {}
                        }
                        if let Some(frame) = decoder.apply(pkt)? {
                            break (
                                frame.epoch,
                                frame.seq,
                                frame.display_id.clone(),
                                frame.width,
                                frame.height,
                                0u128,
                            );
                        }
                    }
                    SessionMessage::H264Frame {
                        epoch,
                        seq,
                        captured_at_ms,
                        display_id,
                        orig_width,
                        orig_height,
                        is_keyframe,
                        annex_b,
                        ..
                    } => {
                        codec_name = "h264";
                        is_full = is_keyframe;
                        wire_bytes = annex_b.len();
                        #[cfg(feature = "h264")]
                        let dec_ms = {
                            let td = Instant::now();
                            let _ = h264_decoder.decode_bgra(&annex_b)?;
                            td.elapsed().as_millis()
                        };
                        #[cfg(not(feature = "h264"))]
                        let dec_ms = 0u128;
                        e2e_ms = crate::policy_cmd::now_epoch_ms().saturating_sub(captured_at_ms);
                        break (epoch, seq, display_id, orig_width, orig_height, dec_ms);
                    }
                    SessionMessage::MotionFrame {
                        epoch,
                        seq,
                        display_id,
                        orig_width,
                        orig_height,
                        jpeg,
                        ..
                    } => {
                        codec_name = "motion_jpeg";
                        is_full = true;
                        wire_bytes = jpeg.len();
                        break (epoch, seq, display_id, orig_width, orig_height, 0u128);
                    }
                    SessionMessage::RevokeNotice { reason } => {
                        bail!("session revoked by host: {reason}");
                    }
                    other => bail!("unexpected message while receiving frame: {other:?}"),
                }
            };
            received += 1;
            let ms = t0.elapsed().as_millis();

            frame_reports.push(serde_json::json!({
                "codec": codec_name,
                "epoch": epoch,
                "seq": seq,
                "display": display_id,
                "width": width,
                "height": height,
                "is_full": is_full,
                "tiles": tile_count,
                "wire_bytes": wire_bytes,
                "diff_px": 0,
                "dec_ms": dec_ms,
                "e2e_ms": e2e_ms,
                "ms": ms,
            }));

            if let Some(target_idx) = args.switch_to {
                if !switched && target_idx != active_stream_index {
                    switched = true;
                    send_msg(
                        &mut ch,
                        &SessionMessage::RequestStream {
                            stream_index: target_idx,
                        },
                    )
                    .await?;
                    continue;
                }
            }
            send_msg(&mut ch, &SessionMessage::AckFrame { epoch, seq }).await?;
        }
    }

    if !args.viewer_stream {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "peer_fp": ch.peer.fingerprint_hex(),
                "can_input": can_input,
                "streams": streams.iter().map(|s| serde_json::json!({
                    "index": s.index,
                    "node_id": s.node_id,
                    "mapping_id": s.mapping_id,
                    "width": s.width,
                    "height": s.height,
                    "pos_x": s.pos_x,
                    "pos_y": s.pos_y,
                })).collect::<Vec<_>>(),
                "frames": frame_reports,
            }))?
        );
    }
    Ok(())
}
