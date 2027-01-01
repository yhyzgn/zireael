use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
#[cfg(feature = "h264")]
use ciri_media::H264Decoder;
use ciri_media::{ExactPacket, ExactTileDecoder, MediaMode, SessionMessage};
use ciri_transport::{handshake_initiator, HbbsClient, RelayConfig, SecureError};
use gpui::RenderImage;
use image::{Frame as ImageFrame, ImageBuffer, Rgba};
use smallvec::SmallVec;
use tokio::net::TcpStream;
use tokio::sync::mpsc;

use crate::clipboard_files::{
    cleanup_stale_staging_dirs, local_clipboard_staging_root, plan_clipboard_batch,
    read_system_clipboard_files_blocking, resolve_batch_clipboard_targets,
    write_system_clipboard_files_blocking, ClipboardBatchPlan, ClipboardFileSyncTracker,
    CLIPBOARD_STAGING_SUBDIR,
};
use crate::diagnostics::{log_error, log_info, log_trace, log_warn};
use crate::storage::{
    default_identity_path, load_or_create_identity, now_epoch_ms, parse_fingerprint_hex,
};
use crate::transfer::{
    decompress_zstd_chunk, read_system_clipboard_blocking, record_in_cas,
    send_file_stream_with_progress, ClipboardSyncTracker, IncomingFileTransfer,
};

use super::{
    push_frame, push_notice, recv_msg, send_msg, EngineCommand, FrameCodec, PresentedFrame,
    PointerMailbox, SessionMailbox, SessionNotice,
};

fn bgra_to_render_image(width: u32, height: u32, bgra: Vec<u8>) -> Result<Arc<RenderImage>> {
    let img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::from_raw(width, height, bgra)
        .ok_or_else(|| anyhow::anyhow!("invalid BGRA buffer dimensions {width}x{height}"))?;
    let mut frames: SmallVec<[ImageFrame; 1]> = SmallVec::new();
    frames.push(ImageFrame::new(img));
    Ok(Arc::new(RenderImage::new(frames)))
}

fn rgb24_to_bgra_parallel(rgb24: &[u8], width: u32, height: u32) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut bgra = vec![255u8; w * h * 4];
    let bands = 4usize.min(h.max(1));
    let rows_per_band = h.div_ceil(bands);
    let src_row_bytes = w * 3;
    let dst_row_bytes = w * 4;

    std::thread::scope(|scope| {
        let mut dst_rem = bgra.as_mut_slice();
        let mut row0 = 0usize;
        while row0 < h {
            let rows = rows_per_band.min(h - row0);
            let (dst_band, next) = dst_rem.split_at_mut(rows * dst_row_bytes);
            dst_rem = next;
            let src_band = &rgb24[row0 * src_row_bytes..(row0 + rows) * src_row_bytes];
            scope.spawn(move || {
                for (src_px, dst_px) in src_band.chunks_exact(3).zip(dst_band.chunks_exact_mut(4)) {
                    dst_px[0] = src_px[2];
                    dst_px[1] = src_px[1];
                    dst_px[2] = src_px[0];
                    dst_px[3] = 255;
                }
            });
            row0 += rows;
        }
    });
    bgra
}


pub(super) enum ControllerEndpoint {
    Direct(String),
    Hbbs {
        hbbs: String,
        relay: String,
        relay_key: String,
        peer_id: String,
        self_device_id: String,
        auto_lan_direct: bool,
    },
}

async fn connect_happy_eyeballs(
    hbbs: String,
    relay: String,
    relay_key: String,
    peer_id: String,
    self_device_id: String,
    auto_lan_direct: bool,
) -> Result<(TcpStream, String)> {
    let relay_fut = {
        let hbbs = hbbs.clone();
        let relay = relay.clone();
        let relay_key = relay_key.clone();
        let peer_id = peer_id.clone();
        async move {
            if auto_lan_direct {
                // Give same-LAN 0-hop discovery a tiny 70ms head-start so local traffic
                // avoids unnecessary relay hops without adding perceptible delay on WAN.
                tokio::time::sleep(Duration::from_millis(70)).await;
            }
            let client = HbbsClient::new(RelayConfig {
                rendezvous_addr: hbbs,
                relay_addr: relay,
                server_public_key: relay_key,
                timeout: Duration::from_secs(10),
            });
            let (_uuid, tcp, route) = client
                .controller_connect_signaled(&peer_id, auto_lan_direct)
                .await?;
            let _ = tcp.set_nodelay(true);
            Ok::<(TcpStream, String), anyhow::Error>((tcp, route.display_label()))
        }
    };

    if !auto_lan_direct {
        return relay_fut.await;
    }

    let lan_fut = async move {
        let peer = crate::lan_discovery::probe_lan_peer_by_id(
            &self_device_id,
            &peer_id,
            crate::lan_discovery::default_broadcast_target(),
            Duration::from_millis(240),
        )
        .await
        .ok_or_else(|| anyhow::anyhow!("peer not found on LAN"))?;
        let addr = format!("{}:{}", peer.ip, peer.listen_port);
        let tcp = tokio::time::timeout(Duration::from_millis(450), TcpStream::connect(&addr))
            .await
            .map_err(|_| anyhow::anyhow!("LAN direct connect timeout"))?
            .with_context(|| format!("LAN direct connect failed {addr}"))?;
        let _ = tcp.set_nodelay(true);
        Ok::<(TcpStream, String), anyhow::Error>((tcp, format!("局域网直连 ({})", peer.ip)))
    };

    tokio::pin!(lan_fut);
    tokio::pin!(relay_fut);
    let mut lan_done = false;
    let mut relay_err: Option<anyhow::Error> = None;

    loop {
        tokio::select! {
            res = &mut lan_fut, if !lan_done => {
                lan_done = true;
                if let Ok(pair) = res {
                    return Ok(pair);
                }
                if let Some(err) = relay_err.take() {
                    return Err(err);
                }
            }
            res = &mut relay_fut => {
                match res {
                    Ok(pair) => return Ok(pair),
                    Err(err) => {
                        if lan_done {
                            return Err(err);
                        }
                        relay_err = Some(err);
                    }
                }
            }
        }
    }
}

pub(super) async fn run_controller(
    endpoint: ControllerEndpoint,
    peer_fp_hex: String,
    password: String,
    file_only: bool,
    mut cmd_rx: mpsc::UnboundedReceiver<EngineCommand>,
    file_cancel: Arc<AtomicBool>,
    pointer_mailbox: Arc<PointerMailbox>,
    mailbox: Arc<Mutex<SessionMailbox>>,
    wake_tx: async_channel::Sender<()>,
) -> Result<()> {
    let ctrl_key = load_or_create_identity(&default_identity_path("controller"))?;
    let expected_host_fp = if peer_fp_hex.trim().is_empty() {
        None
    } else {
        Some(parse_fingerprint_hex(&peer_fp_hex)?)
    };

    let (stream, route_label) = match endpoint {
        ControllerEndpoint::Direct(addr) => {
            log_info("session", &format!("发起直连 {addr} (file_only={file_only})"));
            let tcp = TcpStream::connect(&addr)
                .await
                .with_context(|| format!("连接直连地址失败 {addr}"))?;
            let _ = tcp.set_nodelay(true);
            (tcp, "本机回环".into())
        }
        ControllerEndpoint::Hbbs {
            hbbs,
            relay,
            relay_key,
            peer_id,
            self_device_id,
            auto_lan_direct,
        } => {
            log_info(
                "session",
                &format!(
                    "发起连接 peer={peer_id} server={hbbs} auto_lan_direct={auto_lan_direct} (file_only={file_only})"
                ),
            );
            let (tcp, route) = connect_happy_eyeballs(
                hbbs,
                relay,
                relay_key,
                peer_id,
                self_device_id,
                auto_lan_direct,
            )
            .await?;
            log_info("session", &format!("选路成功 route={route}"));
            (tcp, route)
        }
    };

    let wait = Duration::from_secs(20);
    let mut ch =
        handshake_initiator(stream, &ctrl_key, expected_host_fp.as_ref(), wait).await?;
    log_trace(
        "session",
        &format!(
            "加密握手完成 peer_fp={}",
            &ch.peer.fingerprint_hex()[..12]
        ),
    );
    send_msg(
        &mut ch,
        &SessionMessage::AuthRequest {
            password,
            file_only,
        },
    )
    .await?;
    let ready = recv_msg(&mut ch, wait).await?;
    let (streams, active_stream_index, can_input) = match ready {
        SessionMessage::HostReady {
            streams,
            active_stream_index,
            can_input,
        } => {
            log_info(
                "session",
                &format!(
                    "会话就绪 streams={} active={} can_input={}",
                    streams.len(),
                    active_stream_index,
                    can_input
                ),
            );
            (streams, active_stream_index, can_input)
        }
        SessionMessage::AuthFailed { reason } => {
            log_warn("auth", &format!("远端密码认证被拒: {reason}"));
            bail!("验证失败：{reason}");
        }
        SessionMessage::RevokeNotice { reason } => {
            log_warn("session", &format!("远端拒绝连接: {reason}"));
            bail!("对方拒绝连接：{reason}");
        }
        other => {
            log_error("session", &format!("握手响应异常: {other:?}"));
            bail!("握手协议异常: {other:?}");
        }
    };

    if !file_only {
        send_msg(
            &mut ch,
            &SessionMessage::SetMediaMode {
                mode: MediaMode::Auto,
            },
        )
        .await?;
    }

    push_notice(
        &mailbox,
        &wake_tx,
        SessionNotice::Ready {
            peer_fp: ch.peer.fingerprint_hex(),
            route_label,
            streams: streams.clone(),
            active_stream_index,
            can_input,
        },
    );

    let mut exact_decoder = ExactTileDecoder::new();
    #[cfg(feature = "h264")]
    let mut h264_decoder = H264Decoder::new()?;
    let mut current_stream_idx = active_stream_index;
    let mut exact_wire_bytes = 0usize;
    let mut exact_is_full = false;
    let mut next_transfer_id = 1u64;
    let mut pending_download_dest: Option<PathBuf> = None;
    let mut active_download: Option<IncomingFileTransfer> = None;
    let mut download_started: Option<Instant> = None;
    let mut download_last_report: Option<Instant> = None;
    let mut ctrl_clip_tracker = ClipboardSyncTracker::default();
    let mut ctrl_file_tracker = ClipboardFileSyncTracker::default();
    let mut next_clip_batch_id = 1u64;
    let mut pending_local_offer: Option<(u64, ClipboardBatchPlan)> = None;
    if !file_only {
        let staging_root = local_clipboard_staging_root();
        let _ = std::fs::create_dir_all(&staging_root);
        cleanup_stale_staging_dirs(
            &staging_root.join(CLIPBOARD_STAGING_SUBDIR),
            Duration::from_secs(3600),
        );
        if let Ok(Ok(initial_files)) =
            tokio::task::spawn_blocking(read_system_clipboard_files_blocking).await
        {
            ctrl_file_tracker.record_remote(&initial_files);
        }
        if let Ok(Ok(initial)) = tokio::task::spawn_blocking(read_system_clipboard_blocking).await {
            ctrl_clip_tracker.record_remote(&initial);
        }
    }
    let mut clip_tick = tokio::time::interval(Duration::from_millis(900));
    clip_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let (tunnel_out_tx, mut tunnel_out_rx) = mpsc::unbounded_channel::<SessionMessage>();
    let mut ctrl_tunnels = crate::port_forward::ControllerTunnelManager::new(tunnel_out_tx);

    loop {
        tokio::select! {
            biased;
            Some(tmsg) = tunnel_out_rx.recv() => {
                let _ = send_msg(&mut ch, &tmsg).await;
            }
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else {
                    break;
                };
                match cmd {
                    EngineCommand::Stop => break,
                    EngineCommand::SwitchStream(idx) => {
                        current_stream_idx = idx;
                        exact_wire_bytes = 0;
                        send_msg(&mut ch, &SessionMessage::RequestStream { stream_index: idx }).await?;
                    }
                    EngineCommand::SetMediaMode(mode) => {
                        send_msg(&mut ch, &SessionMessage::SetMediaMode { mode }).await?;
                    }
                    EngineCommand::SetMaxEdge(max_edge) => {
                        send_msg(&mut ch, &SessionMessage::SetMaxEdge { max_edge }).await?;
                    }
                    EngineCommand::RequestRefresh => {
                        send_msg(&mut ch, &SessionMessage::NeedFull).await?;
                    }
                    EngineCommand::PointerButton { button, down } if can_input => {
                        // Flush latest coalesced pointer position immediately before click/release
                        // so fast drags and clicks always land at exact coordinates.
                        if let Some(pointer) = pointer_mailbox.take() {
                            let _ = send_msg(
                                &mut ch,
                                &SessionMessage::PointerAbs {
                                    stream_node_id: pointer.node_id,
                                    x: pointer.x,
                                    y: pointer.y,
                                },
                            )
                            .await;
                        }
                        let _ = send_msg(&mut ch, &SessionMessage::PointerButton { button, down }).await;
                    }
                    EngineCommand::PointerAxis { dx, dy } if can_input => {
                        if let Some(pointer) = pointer_mailbox.take() {
                            let _ = send_msg(
                                &mut ch,
                                &SessionMessage::PointerAbs {
                                    stream_node_id: pointer.node_id,
                                    x: pointer.x,
                                    y: pointer.y,
                                },
                            )
                            .await;
                        }
                        let _ = send_msg(&mut ch, &SessionMessage::PointerAxis { dx, dy }).await;
                    }
                    EngineCommand::KeySym { keysym, down } if can_input => {
                        let _ = send_msg(&mut ch, &SessionMessage::KeySym { keysym, down }).await;
                    }
                    EngineCommand::ReleaseAllInput if can_input => {
                        pointer_mailbox.clear();
                        let _ = send_msg(&mut ch, &SessionMessage::ReleaseAllInput).await;
                    }
                    EngineCommand::PushClipboard(text) => {
                        ctrl_clip_tracker.record_remote(&text);
                        let _ = send_msg(&mut ch, &SessionMessage::ClipboardText { text }).await;
                    }
                    EngineCommand::PullClipboard => {
                        let _ = send_msg(&mut ch, &SessionMessage::ClipboardPullReq).await;
                    }
                    EngineCommand::SyncClipboardNow if !file_only => {
                        if let Ok(Ok(files)) =
                            tokio::task::spawn_blocking(read_system_clipboard_files_blocking).await
                        {
                            if !files.is_empty() && ctrl_file_tracker.observe_local(&files) {
                                let batch_id = next_clip_batch_id;
                                next_clip_batch_id = next_clip_batch_id.saturating_add(1);
                                match plan_clipboard_batch(&files, batch_id) {
                                    Ok(plan) if !plan.items.is_empty() => {
                                        if plan.is_speculative {
                                            pending_local_offer = None;
                                            let _ = stream_clipboard_batch_to_peer(
                                                &mut ch,
                                                batch_id,
                                                plan.items,
                                                &mut next_transfer_id,
                                                &file_cancel,
                                                &mailbox,
                                                &wake_tx,
                                            )
                                            .await;
                                        } else {
                                            let summary = plan.summary.clone();
                                            pending_local_offer = Some((batch_id, plan));
                                            push_notice(
                                                &mailbox,
                                                &wake_tx,
                                                SessionNotice::FileTransferStatus {
                                                    ok: true,
                                                    message: format!(
                                                        "已就绪大文件剪贴板: {summary}（在远端按 Ctrl+V 时按需高速传输）"
                                                    ),
                                                },
                                            );
                                        }
                                    }
                                    Ok(_) => {}
                                    Err(err) => push_notice(
                                        &mailbox,
                                        &wake_tx,
                                        SessionNotice::FileTransferStatus {
                                            ok: false,
                                            message: err.to_string(),
                                        },
                                    ),
                                }
                            }
                        }
                    }
                    EngineCommand::FlushPendingClipboardOffer if !file_only => {
                        if let Some((batch_id, plan)) = pending_local_offer.take() {
                            push_notice(
                                &mailbox,
                                &wake_tx,
                                SessionNotice::FileTransferStatus {
                                    ok: true,
                                    message: format!("正在按需传输 {} ...", plan.summary),
                                },
                            );
                            let _ = stream_clipboard_batch_to_peer(
                                &mut ch,
                                batch_id,
                                plan.items,
                                &mut next_transfer_id,
                                &file_cancel,
                                &mailbox,
                                &wake_tx,
                            )
                            .await;
                        }
                    }
                    EngineCommand::PullRemoteClipboardOffer(offer_id) => {
                        let _ = send_msg(
                            &mut ch,
                            &SessionMessage::ClipboardFilePull { offer_id },
                        )
                        .await;
                    }
                    EngineCommand::HostAction(action) => {
                        let _ = send_msg(&mut ch, &SessionMessage::HostAction { action }).await;
                    }
                    EngineCommand::TerminalOpen {
                        session_id,
                        cols,
                        rows,
                    } => {
                        let _ = send_msg(
                            &mut ch,
                            &SessionMessage::TerminalOpen {
                                session_id,
                                cols,
                                rows,
                            },
                        )
                        .await;
                    }
                    EngineCommand::TerminalInput { session_id, data } => {
                        let _ = send_msg(
                            &mut ch,
                            &SessionMessage::TerminalInput { session_id, data },
                        )
                        .await;
                    }
                    EngineCommand::TerminalClose { session_id } => {
                        let _ = send_msg(&mut ch, &SessionMessage::TerminalClose { session_id }).await;
                    }
                    EngineCommand::StartPortForward {
                        local_port,
                        remote_host,
                        remote_port,
                    } => {
                        match ctrl_tunnels
                            .start_forward(local_port, remote_host.clone(), remote_port)
                            .await
                        {
                            Ok(bound) => push_notice(
                                &mailbox,
                                &wake_tx,
                                SessionNotice::PortForwardStatus {
                                    ok: true,
                                    message: format!(
                                        "已开启加密转发 127.0.0.1:{bound} → {remote_host}:{remote_port}"
                                    ),
                                },
                            ),
                            Err(err) => push_notice(
                                &mailbox,
                                &wake_tx,
                                SessionNotice::PortForwardStatus {
                                    ok: false,
                                    message: err.to_string(),
                                },
                            ),
                        }
                    }
                    EngineCommand::StopPortForward { local_port } => {
                        let stopped = ctrl_tunnels.stop_forward(local_port);
                        push_notice(
                            &mailbox,
                            &wake_tx,
                            SessionNotice::PortForwardStatus {
                                ok: stopped,
                                message: if stopped {
                                    format!("已停止本地端口 {local_port} 的转发")
                                } else {
                                    format!("本地端口 {local_port} 未处于转发状态")
                                },
                            },
                        );
                    }
                    EngineCommand::ListRemoteFiles(rel_path) => {
                        let _ = send_msg(&mut ch, &SessionMessage::FileListReq { rel_path }).await;
                    }
                    EngineCommand::UploadFile {
                        local_path,
                        remote_rel_path,
                    } => {
                        let tid = next_transfer_id;
                        next_transfer_id = next_transfer_id.saturating_add(1);
                        file_cancel.store(false, std::sync::atomic::Ordering::SeqCst);
                        let fname = local_path
                            .file_name()
                            .map_or_else(|| remote_rel_path.clone(), |n| n.to_string_lossy().into_owned());
                        let prog_mb = mailbox.clone();
                        let prog_wk = wake_tx.clone();
                        if let Err(err) = send_file_stream_with_progress(
                            &mut ch,
                            tid,
                            &local_path,
                            remote_rel_path,
                            &file_cancel,
                            |sent, total, bps| {
                                push_notice(
                                    &prog_mb,
                                    &prog_wk,
                                    SessionNotice::FileTransferProgress {
                                        file_name: fname.clone(),
                                        is_upload: true,
                                        transferred_bytes: sent,
                                        total_bytes: total,
                                        bytes_per_sec: bps,
                                    },
                                );
                            },
                        )
                        .await
                        {
                            push_notice(
                                &mailbox,
                                &wake_tx,
                                SessionNotice::FileTransferStatus {
                                    ok: false,
                                    message: format!("上传中断: {err}"),
                                },
                            );
                        }
                    }
                    EngineCommand::DownloadFile {
                        remote_rel_path,
                        local_dest,
                    } => {
                        file_cancel.store(false, std::sync::atomic::Ordering::SeqCst);
                        pending_download_dest = Some(local_dest);
                        let _ = send_msg(
                            &mut ch,
                            &SessionMessage::FilePullReq {
                                rel_path: remote_rel_path,
                            },
                        )
                        .await;
                    }
                    EngineCommand::CancelFileTransfer => {
                        file_cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                        if let Some(inc) = active_download.take() {
                            inc.cleanup();
                            download_started = None;
                            download_last_report = None;
                            push_notice(
                                &mailbox,
                                &wake_tx,
                                SessionNotice::FileTransferStatus {
                                    ok: false,
                                    message: "下载已取消".into(),
                                },
                            );
                        }
                    }
                    _ => {}
                }
            }
            msg_res = recv_msg(&mut ch, wait) => {
                let msg = match msg_res {
                    Ok(m) => m,
                    Err(err) if matches!(err.downcast_ref::<SecureError>(), Some(SecureError::Timeout)) => {
                        continue;
                    }
                    Err(err) => return Err(err),
                };
                match msg {
                    SessionMessage::H264Frame {
                        epoch,
                        seq,
                        captured_at_ms,
                        display_id,
                        orig_width,
                        orig_height,
                        coded_width,
                        coded_height,
                        annex_b,
                        ..
                    } if !file_only => {
                        if let Some(s) = streams.iter().find(|s| s.mapping_id == display_id) {
                            current_stream_idx = s.index;
                        }
                        #[cfg(feature = "h264")]
                        {
                            // Acknowledge immediately so the host can capture & encode frame N+1
                            // in parallel while we decode and upload frame N.
                            send_msg(&mut ch, &SessionMessage::AckFrame { epoch, seq }).await?;
                            let wire_bytes = annex_b.len();
                            let t_dec = Instant::now();
                            if let Some(decoded) = h264_decoder.decode_bgra(&annex_b)? {
                                let image = bgra_to_render_image(
                                    decoded.width,
                                    decoded.height,
                                    decoded.bgra,
                                )?;
                                let decode_ms = t_dec.elapsed().as_millis() as u32;
                                push_frame(
                                    &mailbox,
                                    &wake_tx,
                                    PresentedFrame {
                                        image,
                                        codec: FrameCodec::H264,
                                        stream_index: current_stream_idx,
                                        orig_width,
                                        orig_height,
                                        coded_width,
                                        coded_height,
                                        wire_bytes,
                                        captured_at_ms: Some(captured_at_ms),
                                        decoded_at_ms: now_epoch_ms(),
                                        decode_ms,
                                    },
                                );
                            }
                        }
                        #[cfg(not(feature = "h264"))]
                        {
                            let _ = (captured_at_ms, orig_width, orig_height, coded_width, coded_height, annex_b);
                            send_msg(&mut ch, &SessionMessage::AckFrame { epoch, seq }).await?;
                            let _ = send_msg(
                                &mut ch,
                                &SessionMessage::SetMediaMode {
                                    mode: MediaMode::Exact,
                                },
                            )
                            .await;
                        }
                    }
                    SessionMessage::Exact(pkt) if !file_only => {
                        match &pkt {
                            ExactPacket::Begin(b) => {
                                exact_wire_bytes = 0;
                                exact_is_full = b.base_seq.is_none();
                            }
                            ExactPacket::Tile(t) => {
                                exact_wire_bytes += t.bytes.len();
                            }
                            ExactPacket::End(_) => {}
                        }
                        let t_dec = Instant::now();
                        let meta = exact_decoder.apply(pkt)?.map(|frame| {
                            (
                                frame.epoch,
                                frame.seq,
                                frame.width,
                                frame.height,
                                frame.display_id.clone(),
                            )
                        });
                        if let Some((epoch, seq, width, height, display_id)) = meta {
                            if !exact_is_full
                                && exact_wire_bytes == 0
                                && exact_decoder.last_dirty_rects().is_empty()
                            {
                                send_msg(&mut ch, &SessionMessage::AckFrame { epoch, seq }).await?;
                                continue;
                            }
                            if let Some(s) = streams.iter().find(|s| s.mapping_id == display_id) {
                                current_stream_idx = s.index;
                            }
                            if let Some(front) = exact_decoder.front() {
                                send_msg(&mut ch, &SessionMessage::AckFrame { epoch, seq }).await?;
                                let bgra = rgb24_to_bgra_parallel(&front.rgb24, width, height);
                                let image = bgra_to_render_image(width, height, bgra)?;
                                let decode_ms = t_dec.elapsed().as_millis() as u32;
                                push_frame(
                                    &mailbox,
                                    &wake_tx,
                                    PresentedFrame {
                                        image,
                                        codec: FrameCodec::Exact,
                                        stream_index: current_stream_idx,
                                        orig_width: width,
                                        orig_height: height,
                                        coded_width: width,
                                        coded_height: height,
                                        wire_bytes: exact_wire_bytes,
                                        captured_at_ms: None,
                                        decoded_at_ms: now_epoch_ms(),
                                        decode_ms,
                                    },
                                );
                            }
                        }
                    }
                    SessionMessage::ClipboardText { text } => {
                        ctrl_clip_tracker.record_remote(&text);
                        push_notice(&mailbox, &wake_tx, SessionNotice::RemoteClipboard(text));
                    }
                    SessionMessage::FileListResp {
                        rel_path,
                        entries,
                        error,
                    } => {
                        push_notice(
                            &mailbox,
                            &wake_tx,
                            SessionNotice::RemoteFileList {
                                rel_path,
                                entries,
                                error,
                            },
                        );
                    }
                    SessionMessage::FileSendBegin {
                        transfer_id,
                        rel_path,
                        total_bytes,
                        sha256,
                    } => {
                        if let Some(old) = active_download.take() {
                            old.cleanup();
                        }
                        let is_clip_staged =
                            rel_path.starts_with(&format!("{CLIPBOARD_STAGING_SUBDIR}/"));
                        let dest = if is_clip_staged {
                            let staging_root = local_clipboard_staging_root();
                            let _ = std::fs::create_dir_all(&staging_root);
                            match ciri_access::resolve_whitelisted_path(&staging_root, &rel_path) {
                                Ok(p) => p,
                                Err(err) => {
                                    push_notice(
                                        &mailbox,
                                        &wake_tx,
                                        SessionNotice::FileTransferStatus {
                                            ok: false,
                                            message: format!("拒绝非法剪贴板文件路径: {err}"),
                                        },
                                    );
                                    continue;
                                }
                            }
                        } else {
                            pending_download_dest.take().unwrap_or_else(|| {
                                let file_name = std::path::Path::new(&rel_path)
                                    .file_name()
                                    .map_or_else(|| "download.bin".into(), |n| n.to_os_string());
                                crate::transfer::default_local_transfer_dir().join(file_name)
                            })
                        };
                        match IncomingFileTransfer::begin_local_download(
                            transfer_id,
                            dest.clone(),
                            total_bytes,
                            sha256,
                        ) {
                            Ok(inc) => {
                                if total_bytes == 0 {
                                    match inc.finalize_empty() {
                                        Ok(()) => push_notice(
                                            &mailbox,
                                            &wake_tx,
                                            SessionNotice::FileTransferStatus {
                                                ok: true,
                                                message: format!("已下载到 {} (SHA-256 校验通过)", dest.display()),
                                            },
                                        ),
                                        Err(err) => push_notice(
                                            &mailbox,
                                            &wake_tx,
                                            SessionNotice::FileTransferStatus {
                                                ok: false,
                                                message: format!("下载校验失败: {err}"),
                                            },
                                        ),
                                    }
                                } else {
                                    let now = Instant::now();
                                    download_started = Some(now);
                                    download_last_report = Some(now);
                                    let fname = dest
                                        .file_name()
                                        .map_or_else(|| rel_path.clone(), |n| n.to_string_lossy().into_owned());
                                    push_notice(
                                        &mailbox,
                                        &wake_tx,
                                        SessionNotice::FileTransferProgress {
                                            file_name: fname,
                                            is_upload: false,
                                            transferred_bytes: 0,
                                            total_bytes,
                                            bytes_per_sec: 0,
                                        },
                                    );
                                    active_download = Some(inc);
                                }
                            }
                            Err(err) => {
                                push_notice(
                                    &mailbox,
                                    &wake_tx,
                                    SessionNotice::FileTransferStatus {
                                        ok: false,
                                        message: format!("创建本地文件失败: {err}"),
                                    },
                                );
                            }
                        }
                    }
                    SessionMessage::FileChunk {
                        transfer_id,
                        offset,
                        data,
                    } => {
                        handle_controller_incoming_chunk(
                            transfer_id,
                            offset,
                            &data,
                            &file_cancel,
                            &mut active_download,
                            &mut download_started,
                            &mut download_last_report,
                            &mailbox,
                            &wake_tx,
                        );
                    }
                    SessionMessage::FileChunkZstd {
                        transfer_id,
                        offset,
                        raw_len,
                        zstd_data,
                    } => match decompress_zstd_chunk(&zstd_data, raw_len) {
                        Ok(raw) => handle_controller_incoming_chunk(
                            transfer_id,
                            offset,
                            &raw,
                            &file_cancel,
                            &mut active_download,
                            &mut download_started,
                            &mut download_last_report,
                            &mailbox,
                            &wake_tx,
                        ),
                        Err(err) => {
                            if let Some(inc) = active_download.take() {
                                inc.cleanup();
                            }
                            download_started = None;
                            download_last_report = None;
                            push_notice(
                                &mailbox,
                                &wake_tx,
                                SessionNotice::FileTransferStatus {
                                    ok: false,
                                    message: format!("下载解压失败: {err}"),
                                },
                            );
                        }
                    },
                    SessionMessage::ClipboardFileOffer {
                        offer_id,
                        summary,
                        ..
                    } => {
                        push_notice(
                            &mailbox,
                            &wake_tx,
                            SessionNotice::RemoteClipboardFileOffer { offer_id, summary },
                        );
                    }
                    SessionMessage::FileTransferAck { ok, detail, .. } => {
                        push_notice(
                            &mailbox,
                            &wake_tx,
                            SessionNotice::FileTransferStatus {
                                ok,
                                message: detail,
                            },
                        );
                    }
                    SessionMessage::HostActionResult { ok, message } => {
                        push_notice(
                            &mailbox,
                            &wake_tx,
                            SessionNotice::HostActionResult { ok, message },
                        );
                    }
                    SessionMessage::TerminalOutput { data, .. } => {
                        push_notice(
                            &mailbox,
                            &wake_tx,
                            SessionNotice::TerminalOutput {
                                text: String::from_utf8_lossy(&data).into_owned(),
                            },
                        );
                    }
                    SessionMessage::TerminalClosed { reason, .. } => {
                        push_notice(
                            &mailbox,
                            &wake_tx,
                            SessionNotice::TerminalClosed { reason },
                        );
                    }
                    SessionMessage::TunnelOpened {
                        tunnel_id,
                        ok,
                        error,
                    } => {
                        if !ok {
                            ctrl_tunnels.handle_remote_close(tunnel_id);
                            push_notice(
                                &mailbox,
                                &wake_tx,
                                SessionNotice::PortForwardStatus {
                                    ok: false,
                                    message: format!("远端拒绝转发连接 #{tunnel_id}: {error}"),
                                },
                            );
                        }
                    }
                    SessionMessage::TunnelData { tunnel_id, data } => {
                        ctrl_tunnels.handle_remote_data(tunnel_id, data);
                    }
                    SessionMessage::TunnelClose { tunnel_id, .. } => {
                        ctrl_tunnels.handle_remote_close(tunnel_id);
                    }
                    SessionMessage::ClipboardFileBatchCommit {
                        batch_id,
                        rel_paths,
                    } => {
                        let staging_root = local_clipboard_staging_root();
                        match resolve_batch_clipboard_targets(&staging_root, batch_id, &rel_paths) {
                            Ok(targets) if !targets.is_empty() => {
                                let count = targets.len();
                                ctrl_file_tracker.record_remote(&targets);
                                let write_targets = targets.clone();
                                let res = tokio::task::spawn_blocking(move || {
                                    write_system_clipboard_files_blocking(&write_targets)
                                })
                                .await
                                .unwrap_or_else(|e| Err(anyhow::anyhow!("{e}")));
                                match res {
                                    Ok(()) => push_notice(
                                        &mailbox,
                                        &wake_tx,
                                        SessionNotice::FileTransferStatus {
                                            ok: true,
                                            message: format!(
                                                "已同步远端 {count} 项文件到本机剪贴板，直接 Ctrl+V 即可粘贴"
                                            ),
                                        },
                                    ),
                                    Err(err) => push_notice(
                                        &mailbox,
                                        &wake_tx,
                                        SessionNotice::FileTransferStatus {
                                            ok: false,
                                            message: format!("写入本机文件剪贴板失败: {err}"),
                                        },
                                    ),
                                }
                            }
                            Ok(_) => {}
                            Err(err) => push_notice(
                                &mailbox,
                                &wake_tx,
                                SessionNotice::FileTransferStatus {
                                    ok: false,
                                    message: format!("校验远端剪贴板文件失败: {err}"),
                                },
                            ),
                        }
                    }
                    SessionMessage::RevokeNotice { reason } => {
                        bail!("会话已被被控端撤销: {reason}");
                    }
                    _ => {}
                }
            }
            _ = pointer_mailbox.notified(), if can_input => {
                if let Some(pointer) = pointer_mailbox.take() {
                    let _ = send_msg(
                        &mut ch,
                        &SessionMessage::PointerAbs {
                            stream_node_id: pointer.node_id,
                            x: pointer.x,
                            y: pointer.y,
                        },
                    )
                    .await;
                }
            }
            _ = clip_tick.tick(), if !file_only => {
                if let Ok(Ok(files)) =
                    tokio::task::spawn_blocking(read_system_clipboard_files_blocking).await
                {
                    if !files.is_empty() {
                        if ctrl_file_tracker.observe_local(&files) {
                            let batch_id = next_clip_batch_id;
                            next_clip_batch_id = next_clip_batch_id.saturating_add(1);
                            match plan_clipboard_batch(&files, batch_id) {
                                Ok(plan) if !plan.items.is_empty() => {
                                    if plan.is_speculative {
                                        pending_local_offer = None;
                                        let _ = stream_clipboard_batch_to_peer(
                                            &mut ch,
                                            batch_id,
                                            plan.items,
                                            &mut next_transfer_id,
                                            &file_cancel,
                                            &mailbox,
                                            &wake_tx,
                                        )
                                        .await;
                                    } else {
                                        let summary = plan.summary.clone();
                                        pending_local_offer = Some((batch_id, plan));
                                        push_notice(
                                            &mailbox,
                                            &wake_tx,
                                            SessionNotice::FileTransferStatus {
                                                ok: true,
                                                message: format!(
                                                    "已就绪大文件剪贴板: {summary}（在远端按 Ctrl+V 时按需高速传输）"
                                                ),
                                            },
                                        );
                                    }
                                }
                                Ok(_) => {}
                                Err(err) => {
                                    push_notice(
                                        &mailbox,
                                        &wake_tx,
                                        SessionNotice::FileTransferStatus {
                                            ok: false,
                                            message: err.to_string(),
                                        },
                                    );
                                }
                            }
                        }
                        continue;
                    }
                }
                if let Ok(Ok(text)) = tokio::task::spawn_blocking(read_system_clipboard_blocking).await {
                    if ctrl_clip_tracker.observe_local(&text) {
                        let _ = send_msg(&mut ch, &SessionMessage::ClipboardText { text }).await;
                    }
                }
            }
        }
    }

    if let Some(inc) = active_download {
        inc.cleanup();
    }
    Ok(())
}

fn handle_controller_incoming_chunk(
    transfer_id: u64,
    offset: u64,
    data: &[u8],
    file_cancel: &Arc<AtomicBool>,
    active_download: &mut Option<IncomingFileTransfer>,
    download_started: &mut Option<Instant>,
    download_last_report: &mut Option<Instant>,
    mailbox: &Arc<Mutex<SessionMailbox>>,
    wake_tx: &async_channel::Sender<()>,
) {
    if let Some(mut inc) = active_download.take() {
        if inc.transfer_id != transfer_id {
            inc.cleanup();
            return;
        }
        if file_cancel.load(std::sync::atomic::Ordering::Relaxed) {
            inc.cleanup();
            *download_started = None;
            *download_last_report = None;
            return;
        }
        match inc.push_chunk(offset, data) {
            Ok(true) => {
                *download_started = None;
                *download_last_report = None;
                record_in_cas(
                    &local_clipboard_staging_root(),
                    &inc.target_path,
                    &inc.expected_sha256,
                );
                push_notice(
                    mailbox,
                    wake_tx,
                    SessionNotice::FileTransferStatus {
                        ok: true,
                        message: format!(
                            "下载完成: {} ({} B · SHA-256 校验通过)",
                            inc.target_path.display(),
                            inc.total_bytes
                        ),
                    },
                );
            }
            Ok(false) => {
                let should_report = download_last_report
                    .is_none_or(|t| t.elapsed() >= Duration::from_millis(120));
                if should_report {
                    let elapsed = download_started
                        .map_or(0.001, |s| s.elapsed().as_secs_f64().max(0.001));
                    let bps = (inc.received_bytes as f64 / elapsed) as u64;
                    let fname = inc
                        .target_path
                        .file_name()
                        .map_or_else(|| "download".into(), |n| n.to_string_lossy().into_owned());
                    push_notice(
                        mailbox,
                        wake_tx,
                        SessionNotice::FileTransferProgress {
                            file_name: fname,
                            is_upload: false,
                            transferred_bytes: inc.received_bytes,
                            total_bytes: inc.total_bytes,
                            bytes_per_sec: bps,
                        },
                    );
                    *download_last_report = Some(Instant::now());
                }
                *active_download = Some(inc);
            }
            Err(err) => {
                inc.cleanup();
                *download_started = None;
                *download_last_report = None;
                push_notice(
                    mailbox,
                    wake_tx,
                    SessionNotice::FileTransferStatus {
                        ok: false,
                        message: format!("下载失败: {err}"),
                    },
                );
            }
        }
    }
}

async fn stream_clipboard_batch_to_peer(
    ch: &mut ciri_transport::SecureChannel<TcpStream>,
    batch_id: u64,
    items: Vec<(PathBuf, String)>,
    next_transfer_id: &mut u64,
    file_cancel: &Arc<AtomicBool>,
    mailbox: &Arc<Mutex<SessionMailbox>>,
    wake_tx: &async_channel::Sender<()>,
) -> Result<()> {
    file_cancel.store(false, std::sync::atomic::Ordering::SeqCst);
    let mut rel_paths = Vec::with_capacity(items.len());
    for (local_path, rel_path) in items {
        let tid = *next_transfer_id;
        *next_transfer_id = next_transfer_id.saturating_add(1);
        let fname = local_path
            .file_name()
            .map_or_else(|| rel_path.clone(), |n| n.to_string_lossy().into_owned());
        let prog_mb = mailbox.clone();
        let prog_wk = wake_tx.clone();
        if let Err(err) = send_file_stream_with_progress(
            ch,
            tid,
            &local_path,
            rel_path.clone(),
            file_cancel,
            |sent, total, bps| {
                push_notice(
                    &prog_mb,
                    &prog_wk,
                    SessionNotice::FileTransferProgress {
                        file_name: fname.clone(),
                        is_upload: true,
                        transferred_bytes: sent,
                        total_bytes: total,
                        bytes_per_sec: bps,
                    },
                );
            },
        )
        .await
        {
            push_notice(
                mailbox,
                wake_tx,
                SessionNotice::FileTransferStatus {
                    ok: false,
                    message: format!("剪贴板文件同步中断: {err}"),
                },
            );
            return Err(err);
        }
        rel_paths.push(rel_path);
    }
    if !rel_paths.is_empty() {
        let _ = send_msg(
            ch,
            &SessionMessage::ClipboardFileBatchCommit {
                batch_id,
                rel_paths,
            },
        )
        .await;
    }
    Ok(())
}

