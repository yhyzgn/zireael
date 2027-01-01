use std::collections::BTreeSet;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use ciri_access::{
    authorized_receive_root, authorized_send_root, evaluate_effective_permissions,
    resolve_whitelisted_path, AccessRequest, Capability, EvalContext, GrantRecord, GrantState,
    SceneKind, SessionMode,
};
#[cfg(feature = "h264")]
use ciri_media::{H264Encoder, NativeFrameRef, SourcePixelFormat};
use ciri_media::{
    ExactFrame, ExactTileEncoder, HostActionKind, MediaMode, SessionMessage, StreamDescriptor,
};
use ciri_transport::{
    ed25519_fingerprint, ed25519_fingerprint_hex, handshake_responder, HbbsClient, RelayConfig,
    SecureChannel, SecureError,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

use crate::clipboard_files::{
    cleanup_stale_staging_dirs, plan_clipboard_batch, read_system_clipboard_files_blocking,
    resolve_batch_clipboard_targets, write_system_clipboard_files_blocking, ClipboardBatchPlan,
    ClipboardFileSyncTracker, CLIPBOARD_STAGING_SUBDIR,
};
use crate::diagnostics::{log_info, log_warn};
use crate::host_backend::HostBackend;
use crate::host_control::{lock_host_screen, unlock_host_screen, HostSessionGuard};
use crate::storage::{
    default_identity_path, default_policy_path, load_or_create_identity, load_or_init_policy,
    now_epoch_ms, os_username, AppSettings,
};
use crate::transfer::{
    decompress_zstd_chunk, list_whitelisted_for_peer, read_system_clipboard_blocking,
    record_in_cas, send_file_stream, try_restore_from_cas, write_system_clipboard_blocking,
    ClipboardSyncTracker, HostPolicyToggles, IncomingFileTransfer,
};

use super::{recv_msg, send_msg, HostAuthState, HostServiceEvent};

fn build_host_decision(
    descriptors: &[StreamDescriptor],
    allow_input: bool,
    toggles: &HostPolicyToggles,
    mode: SessionMode,
    scene: SceneKind,
    host_fp_hex: &str,
    peer_fp_hex: &str,
) -> Result<ciri_access::AccessDecision> {
    let policy_path = default_policy_path();
    let mut access_store = load_or_init_policy(&policy_path)?;
    if access_store.global_paused {
        bail!("host policy paused");
    }
    if access_store.grants.iter().any(|g| {
        g.controller_key_fp.eq_ignore_ascii_case(peer_fp_hex)
            && matches!(g.state, GrantState::Revoked | GrantState::Paused)
    }) {
        bail!("grant revoked");
    }

    let now_ms = now_epoch_ms();
    let mut scopes = BTreeSet::new();
    for d in descriptors {
        scopes.insert(Capability::ViewDisplay(d.mapping_id.clone()));
    }
    if allow_input && !toggles.view_only_default {
        scopes.insert(Capability::Input);
    }
    if toggles.allow_clipboard_read {
        scopes.insert(Capability::ClipboardRead);
    }
    if toggles.allow_clipboard_write {
        scopes.insert(Capability::ClipboardWrite);
    }
    let root_str = toggles.shared_dir.display().to_string();
    if toggles.allow_file_upload {
        scopes.insert(Capability::FilesSend(root_str.clone()));
    }
    if toggles.allow_file_download {
        scopes.insert(Capability::FilesReceive(root_str));
    }

    let grant_id = format!("session-{}", &peer_fp_hex[..peer_fp_hex.len().min(12)]);
    let grant = access_store.upsert_grant(
        GrantRecord {
            grant_id,
            controller_key_fp: peer_fp_hex.to_owned(),
            host_key_fp: host_fp_hex.to_owned(),
            target_os_user: os_username(),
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
    Ok(evaluate_effective_permissions(
        &AccessRequest {
            requested: scopes,
            mode,
            scene,
            peer_verified: true,
            controller_key_fp: peer_fp_hex.to_owned(),
            host_key_fp: host_fp_hex.to_owned(),
            target_os_user: os_username(),
            now_ms,
        },
        &ctx,
    ))
}

async fn handle_host_incoming_chunk(
    ch: &mut SecureChannel<TcpStream>,
    decision: &ciri_access::AccessDecision,
    active_upload: &mut Option<IncomingFileTransfer>,
    transfer_id: u64,
    offset: u64,
    data: &[u8],
) {
    if let Some(mut inc) = active_upload.take() {
        if inc.transfer_id != transfer_id {
            inc.cleanup();
            return;
        }
        match inc.push_chunk(offset, data) {
            Ok(true) => {
                if let Ok(root) = authorized_send_root(decision) {
                    record_in_cas(&root, &inc.target_path, &inc.expected_sha256);
                }
                let _ = send_msg(
                    ch,
                    &SessionMessage::FileTransferAck {
                        transfer_id,
                        ok: true,
                        detail: format!(
                            "上传成功: {} ({} B · SHA-256 校验通过)",
                            inc.target_path.display(),
                            inc.total_bytes
                        ),
                    },
                )
                .await;
            }
            Ok(false) => {
                *active_upload = Some(inc);
            }
            Err(err) => {
                inc.cleanup();
                let _ = send_msg(
                    ch,
                    &SessionMessage::FileTransferAck {
                        transfer_id,
                        ok: false,
                        detail: format!("上传中断/校验失败: {err}"),
                    },
                )
                .await;
            }
        }
    }
}

async fn handle_host_aux_message(
    msg: SessionMessage,
    ch: &mut SecureChannel<TcpStream>,
    decision: &ciri_access::AccessDecision,
    active_upload: &mut Option<IncomingFileTransfer>,
    next_pull_id: &mut u64,
    host_clip_tracker: &mut ClipboardSyncTracker,
    host_file_tracker: &mut ClipboardFileSyncTracker,
) -> Result<()> {
    match msg {
        SessionMessage::ClipboardText { text } => {
            if !decision.allowed.contains(&Capability::ClipboardWrite) {
                let _ = send_msg(
                    ch,
                    &SessionMessage::FileTransferAck {
                        transfer_id: 0,
                        ok: false,
                        detail: "剪贴板写入被宿主安全策略拒绝".into(),
                    },
                )
                .await;
                return Ok(());
            }
            host_clip_tracker.record_remote(&text);
            let res = tokio::task::spawn_blocking(move || write_system_clipboard_blocking(&text))
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("{e}")));
            let (ok, detail) = match res {
                Ok(()) => (true, "已将文本写入远端剪贴板".into()),
                Err(err) => (false, format!("写入远端剪贴板失败: {err}")),
            };
            let _ = send_msg(
                ch,
                &SessionMessage::FileTransferAck {
                    transfer_id: 0,
                    ok,
                    detail,
                },
            )
            .await;
        }
        SessionMessage::ClipboardPullReq => {
            if !decision.allowed.contains(&Capability::ClipboardRead) {
                let _ = send_msg(
                    ch,
                    &SessionMessage::FileTransferAck {
                        transfer_id: 0,
                        ok: false,
                        detail: "剪贴板读取被宿主安全策略拒绝".into(),
                    },
                )
                .await;
                return Ok(());
            }
            let res = tokio::task::spawn_blocking(read_system_clipboard_blocking)
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("{e}")));
            match res {
                Ok(text) => {
                    let _ = send_msg(ch, &SessionMessage::ClipboardText { text }).await;
                }
                Err(err) => {
                    let _ = send_msg(
                        ch,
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
        SessionMessage::FileListReq { rel_path } => {
            let resp = list_whitelisted_for_peer(decision, &rel_path);
            let _ = send_msg(ch, &resp).await;
        }
        SessionMessage::FileSendBegin {
            transfer_id,
            rel_path,
            total_bytes,
            sha256,
        } => {
            if let Some(old) = active_upload.take() {
                old.cleanup();
            }
            if let Ok(root) = authorized_send_root(decision) {
                if let Ok(target) = resolve_whitelisted_path(&root, &rel_path) {
                    if try_restore_from_cas(&root, &target, total_bytes, &sha256) {
                        let _ = send_msg(
                            ch,
                            &SessionMessage::FileTransferAck {
                                transfer_id,
                                ok: true,
                                detail: format!("秒传命中缓存: {rel_path} ({total_bytes} B · SHA-256)"),
                            },
                        )
                        .await;
                        return Ok(());
                    }
                }
            }
            match IncomingFileTransfer::begin_whitelisted(
                decision,
                transfer_id,
                &rel_path,
                total_bytes,
                sha256,
            ) {
                Ok(inc) => {
                    if total_bytes == 0 {
                        let (ok, detail) = match inc.finalize_empty() {
                            Ok(()) => (true, format!("已上传空文件 {rel_path} (SHA-256 校验通过)")),
                            Err(err) => (false, format!("上传失败: {err}")),
                        };
                        let _ = send_msg(
                            ch,
                            &SessionMessage::FileTransferAck {
                                transfer_id,
                                ok,
                                detail,
                            },
                        )
                        .await;
                    } else {
                        *active_upload = Some(inc);
                    }
                }
                Err(err) => {
                    let _ = send_msg(
                        ch,
                        &SessionMessage::FileTransferAck {
                            transfer_id,
                            ok: false,
                            detail: format!("上传被策略/白名单拒绝: {err}"),
                        },
                    )
                    .await;
                }
            }
        }
        SessionMessage::FileChunk {
            transfer_id,
            offset,
            data,
        } => {
            handle_host_incoming_chunk(ch, decision, active_upload, transfer_id, offset, &data)
                .await;
        }
        SessionMessage::FileChunkZstd {
            transfer_id,
            offset,
            raw_len,
            zstd_data,
        } => match decompress_zstd_chunk(&zstd_data, raw_len) {
            Ok(raw) => {
                handle_host_incoming_chunk(ch, decision, active_upload, transfer_id, offset, &raw)
                    .await;
            }
            Err(err) => {
                if let Some(inc) = active_upload.take() {
                    inc.cleanup();
                }
                let _ = send_msg(
                    ch,
                    &SessionMessage::FileTransferAck {
                        transfer_id,
                        ok: false,
                        detail: format!("上传解压失败: {err}"),
                    },
                )
                .await;
            }
        },
        SessionMessage::FilePullReq { rel_path } => {
            let tid = *next_pull_id;
            *next_pull_id = next_pull_id.saturating_add(1);
            let target = authorized_receive_root(decision)
                .and_then(|root| resolve_whitelisted_path(&root, &rel_path));
            match target {
                Ok(path) if path.is_file() => {
                    if let Err(err) = send_file_stream(ch, tid, &path, rel_path).await {
                        let _ = send_msg(
                            ch,
                            &SessionMessage::FileTransferAck {
                                transfer_id: tid,
                                ok: false,
                                detail: format!("发送文件失败: {err}"),
                            },
                        )
                        .await;
                    }
                }
                Ok(_) => {
                    let _ = send_msg(
                        ch,
                        &SessionMessage::FileTransferAck {
                            transfer_id: tid,
                            ok: false,
                            detail: format!("目标不是可读文件: {rel_path}"),
                        },
                    )
                    .await;
                }
                Err(err) => {
                    let _ = send_msg(
                        ch,
                        &SessionMessage::FileTransferAck {
                            transfer_id: tid,
                            ok: false,
                            detail: format!("下载被策略/白名单拒绝: {err}"),
                        },
                    )
                    .await;
                }
            }
        }
        SessionMessage::ClipboardFileBatchCommit {
            batch_id,
            rel_paths,
        } => {
            let root = match authorized_send_root(decision) {
                Ok(r) => r,
                Err(err) => {
                    let _ = send_msg(
                        ch,
                        &SessionMessage::FileTransferAck {
                            transfer_id: batch_id,
                            ok: false,
                            detail: format!("剪贴板文件写入被策略拒绝: {err}"),
                        },
                    )
                    .await;
                    return Ok(());
                }
            };
            match resolve_batch_clipboard_targets(&root, batch_id, &rel_paths) {
                Ok(targets) if !targets.is_empty() => {
                    let count = targets.len();
                    host_file_tracker.record_remote(&targets);
                    let write_targets = targets.clone();
                    let res = tokio::task::spawn_blocking(move || {
                        write_system_clipboard_files_blocking(&write_targets)
                    })
                    .await
                    .unwrap_or_else(|e| Err(anyhow::anyhow!("{e}")));
                    let (ok, detail) = match res {
                        Ok(()) => (
                            true,
                            format!("已同步 {count} 项文件到远端剪贴板，在远端按 Ctrl+V 即可粘贴"),
                        ),
                        Err(err) => (false, format!("写入远端文件剪贴板失败: {err}")),
                    };
                    let _ = send_msg(
                        ch,
                        &SessionMessage::FileTransferAck {
                            transfer_id: batch_id,
                            ok,
                            detail,
                        },
                    )
                    .await;
                }
                Ok(_) => {}
                Err(err) => {
                    let _ = send_msg(
                        ch,
                        &SessionMessage::FileTransferAck {
                            transfer_id: batch_id,
                            ok: false,
                            detail: format!("校验剪贴板文件批次失败: {err}"),
                        },
                    )
                    .await;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

async fn run_host_file_only_loop(
    mut ch: SecureChannel<TcpStream>,
    toggles: HostPolicyToggles,
    scene: SceneKind,
    host_fp_hex: String,
    event_tx: Option<async_channel::Sender<HostServiceEvent>>,
) -> Result<()> {
    let wait = Duration::from_secs(15);
    let peer_fp_hex = ch.peer.fingerprint_hex();
    let decision = match build_host_decision(
        &[],
        false,
        &toggles,
        SessionMode::FileOnly,
        scene,
        &host_fp_hex,
        &peer_fp_hex,
    ) {
        Ok(d) => d,
        Err(err) => {
            let _ = send_msg(
                &mut ch,
                &SessionMessage::RevokeNotice {
                    reason: err.to_string(),
                },
            )
            .await;
            return Err(err);
        }
    };

    send_msg(
        &mut ch,
        &SessionMessage::HostReady {
            streams: Vec::new(),
            active_stream_index: 0,
            can_input: false,
        },
    )
    .await?;

    let mut host_guard = HostSessionGuard::enter(
        toggles.privacy_mode_on_connect,
        toggles.privacy_style.clone(),
        toggles.mute_audio_on_connect,
        toggles.lock_on_disconnect,
        event_tx,
    );
    let mut active_upload: Option<IncomingFileTransfer> = None;
    let mut next_pull_id = 1u64;
    let mut host_clip_tracker = ClipboardSyncTracker::default();
    let mut host_file_tracker = ClipboardFileSyncTracker::default();
    let policy_path = default_policy_path();

    loop {
        match recv_msg(&mut ch, wait).await {
            Ok(msg) => {
                let latest_store = load_or_init_policy(&policy_path)?;
                if !latest_store.is_decision_still_valid(&decision, now_epoch_ms()) {
                    let _ = send_msg(
                        &mut ch,
                        &SessionMessage::RevokeNotice {
                            reason: "授权已撤销".into(),
                        },
                    )
                    .await;
                    break;
                }
                if let SessionMessage::HostAction { action } = msg {
                    let (ok, message) = match action {
                        HostActionKind::LockScreen => match lock_host_screen() {
                            Ok(m) => (true, m),
                            Err(e) => (false, e),
                        },
                        HostActionKind::UnlockScreen => {
                            if !toggles.allow_remote_unlock {
                                (
                                    false,
                                    "被控端未开启「允许远端解锁锁屏」安全选项".into(),
                                )
                            } else {
                                match unlock_host_screen() {
                                    Ok(m) => (true, m),
                                    Err(e) => (false, e),
                                }
                            }
                        }
                        HostActionKind::SetPrivacyMode(enabled) => {
                            match host_guard.set_privacy(enabled) {
                                Ok(m) => (true, m),
                                Err(e) => (false, e),
                            }
                        }
                    };
                    let _ = send_msg(
                        &mut ch,
                        &SessionMessage::HostActionResult { ok, message },
                    )
                    .await;
                    continue;
                }
                handle_host_aux_message(
                    msg,
                    &mut ch,
                    &decision,
                    &mut active_upload,
                    &mut next_pull_id,
                    &mut host_clip_tracker,
                    &mut host_file_tracker,
                )
                .await?;
            }
            Err(err) if matches!(err.downcast_ref::<SecureError>(), Some(SecureError::Timeout)) => {
                continue;
            }
            Err(_) => break,
        }
    }
    if let Some(inc) = active_upload {
        inc.cleanup();
    }
    Ok(())
}

pub(super) async fn run_inprocess_loopback_host(
    ready_tx: tokio::sync::oneshot::Sender<Result<(String, String)>>,
    toggles: HostPolicyToggles,
) -> Result<()> {
    let host_key = load_or_create_identity(&default_identity_path("host"))?;
    let host_fp_hex = ed25519_fingerprint_hex(&host_key.verifying_key());
    let ctrl_key = load_or_create_identity(&default_identity_path("controller"))?;
    let expected_ctrl_fp = ed25519_fingerprint(&ctrl_key.verifying_key());

    let policy_path = default_policy_path();
    let access_store = load_or_init_policy(&policy_path)?;
    if access_store.global_paused {
        let _ = ready_tx.send(Err(anyhow::anyhow!("被控端当前处于全局暂停状态")));
        return Ok(());
    }

    let frame_notify = Arc::new(tokio::sync::Notify::new());
    let notify_cap = Arc::clone(&frame_notify);
    let (backend, descriptors) = match HostBackend::open(Arc::new(move || notify_cap.notify_one())).await {
        Ok(pair) => pair,
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return Ok(());
        }
    };

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let bound_addr = listener.local_addr()?.to_string();
    let _ = ready_tx.send(Ok((bound_addr, host_fp_hex.clone())));

    let (tcp, _) = listener.accept().await?;
    let _ = tcp.set_nodelay(true);
    let wait = Duration::from_secs(15);
    let mut ch = match handshake_responder(tcp, &host_key, Some(&expected_ctrl_fp), wait).await {
        Ok(c) => c,
        Err(err) => {
            backend.close().await;
            return Err(err.into());
        }
    };
    let _ = recv_msg(&mut ch, Duration::from_secs(5)).await;

    run_host_session_loop(
        backend,
        frame_notify,
        descriptors,
        ch,
        false,
        toggles,
        SceneKind::LanDirect,
        host_fp_hex,
        None,
    )
    .await
}

async fn authenticate_incoming_peer(
    ch: &mut SecureChannel<TcpStream>,
    auth: &Arc<Mutex<HostAuthState>>,
) -> Result<bool> {
    let wait = Duration::from_secs(12);
    let msg = recv_msg(ch, wait)
        .await
        .context("等待对端身份验证超时")?;
    let (password, file_only) = match msg {
        SessionMessage::AuthRequest {
            password,
            file_only,
        } => (password, file_only),
        _ => {
            let _ = send_msg(
                ch,
                &SessionMessage::AuthFailed {
                    reason: "请升级客户端后使用密码连接".into(),
                },
            )
            .await;
            bail!("未收到密码验证请求");
        }
    };
    let peer_fp = ch.peer.fingerprint_hex();
    let verdict = match auth.lock() {
        Ok(mut guard) => guard.verify(&peer_fp, &password),
        Err(_) => Err("内部认证状态异常".into()),
    };
    if let Err(reason) = verdict {
        log_warn(
            "host-auth",
            &format!(
                "拒绝未通过认证的接入 peer={} reason={reason}",
                &peer_fp[..peer_fp.len().min(12)]
            ),
        );
        let _ = send_msg(ch, &SessionMessage::AuthFailed { reason: reason.clone() }).await;
        bail!("{reason}");
    }
    log_info(
        "host-auth",
        &format!(
            "允许接入 peer={} file_only={file_only}",
            &peer_fp[..peer_fp.len().min(12)]
        ),
    );
    Ok(file_only)
}

async fn serve_incoming_tcp(
    tcp: TcpStream,
    scene: SceneKind,
    host_key: &ed25519_dalek::SigningKey,
    host_fp_hex: &str,
    auth: &Arc<Mutex<HostAuthState>>,
    toggles: &Arc<Mutex<HostPolicyToggles>>,
    event_tx: &async_channel::Sender<HostServiceEvent>,
) {
    let _ = tcp.set_nodelay(true);
    let wait = Duration::from_secs(15);
    let mut ch = match handshake_responder(tcp, host_key, None, wait).await {
        Ok(c) => c,
        Err(err) => {
            let _ = event_tx.try_send(HostServiceEvent::Status(format!(
                "已拒绝异常连接: {err}"
            )));
            return;
        }
    };

    let file_only = match authenticate_incoming_peer(&mut ch, auth).await {
        Ok(fo) => fo,
        Err(err) => {
            let _ = event_tx.try_send(HostServiceEvent::Status(format!(
                "已拦截未通过验证的连接 ({err})"
            )));
            return;
        }
    };

    let snap_toggles = toggles
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();

    if file_only {
        let _ = event_tx.try_send(HostServiceEvent::Status("远端文件传输连接中...".into()));
        let _ = run_host_file_only_loop(
            ch,
            snap_toggles,
            scene,
            host_fp_hex.to_owned(),
            Some(event_tx.clone()),
        )
        .await;
    } else {
        let frame_notify = Arc::new(tokio::sync::Notify::new());
        let notify_cap = Arc::clone(&frame_notify);
        let (backend, descriptors) =
            match HostBackend::open(Arc::new(move || notify_cap.notify_one())).await {
                Ok(pair) => pair,
                Err(err) => {
                    let _ = send_msg(
                        &mut ch,
                        &SessionMessage::RevokeNotice {
                            reason: format!("屏幕采集权限未就绪: {err}"),
                        },
                    )
                    .await;
                    let _ = event_tx.try_send(HostServiceEvent::Status(format!(
                        "桌面采集授权失败: {err}"
                    )));
                    return;
                }
            };
        let _ = event_tx.try_send(HostServiceEvent::Status(format!(
            "远端正在控制本机（{} 块屏幕）",
            descriptors.len()
        )));
        let allow_input = !snap_toggles.view_only_default;
        let _ = run_host_session_loop(
            backend,
            frame_notify,
            descriptors,
            ch,
            allow_input,
            snap_toggles,
            scene,
            host_fp_hex.to_owned(),
            Some(event_tx.clone()),
        )
        .await;
    }

    if let Ok(mut guard) = auth.lock() {
        if let Some(new_pw) = guard.maybe_rotate_temp_password() {
            let _ = event_tx.try_send(HostServiceEvent::TempPasswordRotated(new_pw));
        }
    }
}

pub(super) struct AbortOnDrop(pub(super) Vec<tokio::task::JoinHandle<()>>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        for handle in &self.0 {
            handle.abort();
        }
    }
}

pub(super) async fn run_combined_host(
    settings: AppSettings,
    auth: Arc<Mutex<HostAuthState>>,
    toggles: Arc<Mutex<HostPolicyToggles>>,
    lan_discoverable: Arc<AtomicBool>,
    event_tx: async_channel::Sender<HostServiceEvent>,
) -> Result<()> {
    let host_key = load_or_create_identity(&default_identity_path("host"))?;
    let host_fp_hex = ed25519_fingerprint_hex(&host_key.verifying_key());
    let policy_path = default_policy_path();

    if !settings.has_relay_server() {
        bail!("未配置可用服务器地址，请先在「设置 → 网络」填写服务器地址");
    }

    let (incoming_tx, mut incoming_rx) = mpsc::channel::<(TcpStream, SceneKind)>(8);
    let mut bg_tasks = AbortOnDrop(Vec::new());

    // Ephemeral LAN direct accelerator listener (never exposed as manual IP:port UI;
    // discovered automatically by Device ID during Happy-Eyeballs path racing).
    let mut lan_direct_port = 0u16;
    if settings.auto_lan_direct {
        if let Ok(listener) = TcpListener::bind("0.0.0.0:0").await {
            if let Ok(addr) = listener.local_addr() {
                lan_direct_port = addr.port();
                let tx_lan = incoming_tx.clone();
                bg_tasks.0.push(tokio::spawn(async move {
                    loop {
                        match listener.accept().await {
                            Ok((tcp, _peer)) => {
                                let _ = tcp.set_nodelay(true);
                                if tx_lan.send((tcp, SceneKind::LanDirect)).await.is_err() {
                                    break;
                                }
                            }
                            Err(_) => {
                                tokio::time::sleep(Duration::from_millis(200)).await;
                            }
                        }
                    }
                }));
            }
        }
    }

    let lan_bind = std::net::SocketAddr::from(([0, 0, 0, 0], crate::lan_discovery::LAN_DISCOVERY_PORT));
    let lan_id = settings.device_id.clone();
    let lan_host_name = crate::storage::os_hostname();
    bg_tasks.0.push(tokio::spawn(async move {
        crate::lan_discovery::run_lan_responder(
            lan_bind,
            lan_id,
            lan_host_name,
            lan_direct_port,
            lan_discoverable,
        )
        .await;
    }));

    let client = HbbsClient::new(RelayConfig {
        rendezvous_addr: settings.server_addr.clone(),
        relay_addr: settings.relay_addr.clone(),
        server_public_key: settings.server_key.clone(),
        timeout: Duration::from_secs(10),
    });
    let device_id = settings.device_id.clone();
    let host_uuid = uuid::Uuid::new_v4().as_bytes().to_vec();
    let host_pk = host_key.verifying_key().to_bytes();
    let tx = incoming_tx.clone();
    bg_tasks.0.push(tokio::spawn(async move {
        loop {
            match client
                .host_register_and_accept_signaled(
                    &device_id,
                    &host_uuid,
                    &host_pk,
                    lan_direct_port,
                    Duration::ZERO,
                )
                .await
            {
                Ok((_uuid, Some(tcp))) => {
                    if tx.send((tcp, SceneKind::Relay)).await.is_err() {
                        break;
                    }
                }
                Ok((_uuid, None)) => {
                    // Controller connected directly via P2P; standby relay socket closed cleanly.
                }
                Err(_) => {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                }
            }
        }
    }));
    drop(incoming_tx);

    let ready_summary = "就绪 · 服务器在线".to_owned();

    loop {
        let access_store = load_or_init_policy(&policy_path)?;
        if access_store.global_paused {
            bail!("已全局暂停远端接入，请在「设置 → 安全与密码」恢复");
        }
        let _ = event_tx.try_send(HostServiceEvent::Status(ready_summary.clone()));
        let Some((tcp, scene)) = incoming_rx.recv().await else {
            break;
        };
        let access_store = load_or_init_policy(&policy_path)?;
        if access_store.global_paused {
            drop(tcp);
            continue;
        }
        serve_incoming_tcp(
            tcp,
            scene,
            &host_key,
            &host_fp_hex,
            &auth,
            &toggles,
            &event_tx,
        )
        .await;
    }

    drop(bg_tasks);
    Ok(())
}

async fn run_host_session_loop(
    mut backend: HostBackend,
    frame_notify: Arc<tokio::sync::Notify>,
    descriptors: Vec<StreamDescriptor>,
    mut ch: SecureChannel<TcpStream>,
    allow_input: bool,
    toggles: HostPolicyToggles,
    scene: SceneKind,
    host_fp_hex: String,
    event_tx: Option<async_channel::Sender<HostServiceEvent>>,
) -> Result<()> {
    const MAX_IN_FLIGHT_FRAMES: u8 = 3;

    let policy_path = default_policy_path();
    let peer_fp_hex = ch.peer.fingerprint_hex();
    let decision = match build_host_decision(
        &descriptors,
        allow_input,
        &toggles,
        SessionMode::PersonalUnattended,
        scene,
        &host_fp_hex,
        &peer_fp_hex,
    ) {
        Ok(d) => d,
        Err(err) => {
            let _ = send_msg(
                &mut ch,
                &SessionMessage::RevokeNotice {
                    reason: err.to_string(),
                },
            )
            .await;
            backend.close().await;
            return Err(err);
        }
    };

    let can_input = decision.allowed.contains(&Capability::Input);
    let mut active_idx = 0usize;
    let mut active_upload: Option<IncomingFileTransfer> = None;
    let mut next_pull_id = 1u64;
    let mut host_clip_tracker = ClipboardSyncTracker::default();
    let mut host_file_tracker = ClipboardFileSyncTracker::default();
    let mut next_host_clip_batch_id = 1u64;
    let mut pending_host_offer: Option<(u64, ClipboardBatchPlan)> = None;
    let can_clip_read = decision.allowed.contains(&Capability::ClipboardRead);
    let can_file_download = authorized_receive_root(&decision).is_ok();
    if let Ok(send_root) = authorized_send_root(&decision) {
        cleanup_stale_staging_dirs(
            &send_root.join(CLIPBOARD_STAGING_SUBDIR),
            Duration::from_secs(3600),
        );
    }
    if can_file_download {
        if let Ok(Ok(initial_files)) =
            tokio::task::spawn_blocking(read_system_clipboard_files_blocking).await
        {
            host_file_tracker.record_remote(&initial_files);
        }
    }
    if can_clip_read {
        if let Ok(Ok(initial)) = tokio::task::spawn_blocking(read_system_clipboard_blocking).await {
            host_clip_tracker.record_remote(&initial);
        }
    }
    send_msg(
        &mut ch,
        &SessionMessage::HostReady {
            streams: descriptors.clone(),
            active_stream_index: active_idx as u32,
            can_input,
        },
    )
    .await?;

enum EncodeCmd {
    Frame {
        captured: ciri_platform::capture::LiveFrame,
        epoch: u64,
        seq: u64,
        display_id: String,
        use_h264: bool,
        settle_now: bool,
        force_idr: bool,
    },
    AckExact {
        epoch: u64,
        seq: u64,
    },
    ResetExact,
    #[cfg(feature = "h264")]
    ResetH264,
    #[cfg(feature = "h264")]
    RequestKeyframe,
    #[cfg(feature = "h264")]
    SetMaxEdge(u32),
    Shutdown,
}

enum EncodedPacket {
    H264 {
        epoch: u64,
        msg: SessionMessage,
        captured: ciri_platform::capture::LiveFrame,
    },
    Exact {
        epoch: u64,
        records: Vec<Vec<u8>>,
    },
    Skipped {
        epoch: u64,
        need_epoch_bump: bool,
    },
}

struct HostEncoderWorker {
    cmd_tx: std::sync::mpsc::Sender<EncodeCmd>,
    out_rx: mpsc::UnboundedReceiver<EncodedPacket>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl HostEncoderWorker {
    fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<EncodeCmd>();
        let (out_tx, out_rx) = mpsc::unbounded_channel::<EncodedPacket>();
        let thread = std::thread::Builder::new()
            .name("zr-host-encoder".into())
            .spawn(move || {
                let mut exact_encoder = ExactTileEncoder::new();
                #[cfg(feature = "h264")]
                let mut h264_encoder = H264Encoder::default();
                let timing_enabled = std::env::var_os("ZR_TIMING").is_some();
                let mut timing_last_log = Instant::now();
                let mut timing_frames: u32 = 0;

                while let Ok(cmd) = cmd_rx.recv() {
                    match cmd {
                        EncodeCmd::Shutdown => break,
                        EncodeCmd::AckExact { epoch, seq } => {
                            exact_encoder.ack_seq(epoch, seq);
                        }
                        EncodeCmd::ResetExact => {
                            exact_encoder.reset_baseline();
                        }
                        #[cfg(feature = "h264")]
                        EncodeCmd::ResetH264 => {
                            h264_encoder.reset();
                        }
                        #[cfg(feature = "h264")]
                        EncodeCmd::RequestKeyframe => {
                            h264_encoder.request_keyframe();
                        }
                        #[cfg(feature = "h264")]
                        EncodeCmd::SetMaxEdge(max_edge) => {
                            h264_encoder.set_max_edge(max_edge);
                        }
                        EncodeCmd::Frame {
                            captured,
                            epoch,
                            seq,
                            display_id,
                            use_h264,
                            settle_now,
                            force_idr,
                        } => {
                            let t_start = Instant::now();
                            let cap_age_ms = now_epoch_ms().saturating_sub(captured.captured_at_ms);

                            #[cfg(feature = "h264")]
                            if use_h264 {
                                if force_idr {
                                    h264_encoder.request_keyframe();
                                }
                                let src_fmt = match captured.format {
                                    ciri_platform::capture::PixelFormat::Bgrx => {
                                        SourcePixelFormat::Bgrx
                                    }
                                    ciri_platform::capture::PixelFormat::Bgra => {
                                        SourcePixelFormat::Bgra
                                    }
                                    ciri_platform::capture::PixelFormat::Rgbx => {
                                        SourcePixelFormat::Rgbx
                                    }
                                    ciri_platform::capture::PixelFormat::Rgba => {
                                        SourcePixelFormat::Rgba
                                    }
                                    ciri_platform::capture::PixelFormat::Rgb24 => {
                                        SourcePixelFormat::Rgb24
                                    }
                                };
                                let hf = match h264_encoder.encode_native(
                                    NativeFrameRef {
                                        pixels: &captured.pixels,
                                        format: src_fmt,
                                        width: captured.width,
                                        height: captured.height,
                                        stride: captured.stride,
                                        cursor: captured.cursor,
                                    },
                                    true,
                                ) {
                                    Ok(hf) => hf,
                                    Err(err) => {
                                        log_warn(
                                            "host",
                                            &format!("H.264 编码瞬态异常，已重置编码器: {err}"),
                                        );
                                        h264_encoder.reset();
                                        let _ = out_tx.send(EncodedPacket::Skipped {
                                            epoch,
                                            need_epoch_bump: false,
                                        });
                                        continue;
                                    }
                                };
                                let wire_len = hf.annex_b.len();
                                let coded_w = hf.width;
                                let coded_h = hf.height;
                                if timing_enabled {
                                    timing_frames = timing_frames.saturating_add(1);
                                    let elapsed = timing_last_log.elapsed();
                                    if elapsed >= Duration::from_secs(1) {
                                        let fps = f64::from(timing_frames) / elapsed.as_secs_f64();
                                        eprintln!(
                                            "[zr-host] H.264 {coded_w}x{coded_h} (orig {}x{}) cap_age={}ms enc={}ms wire={:.1}KB fps={fps:.1}",
                                            captured.width,
                                            captured.height,
                                            cap_age_ms,
                                            t_start.elapsed().as_millis(),
                                            wire_len as f64 / 1024.0,
                                        );
                                        timing_frames = 0;
                                        timing_last_log = Instant::now();
                                    }
                                }
                                let msg = SessionMessage::H264Frame {
                                    epoch,
                                    seq,
                                    captured_at_ms: captured.captured_at_ms,
                                    display_id,
                                    orig_width: captured.width,
                                    orig_height: captured.height,
                                    coded_width: coded_w,
                                    coded_height: coded_h,
                                    is_keyframe: hf.is_keyframe,
                                    annex_b: hf.annex_b,
                                };
                                if out_tx
                                    .send(EncodedPacket::H264 {
                                        epoch,
                                        msg,
                                        captured,
                                    })
                                    .is_err()
                                {
                                    break;
                                }
                                continue;
                            }
                            #[cfg(not(feature = "h264"))]
                            let _ = (use_h264, force_idr);

                            if settle_now {
                                exact_encoder.reset_baseline();
                            }
                            let rgb24 = match captured.to_rgb24() {
                                Ok(buf) => buf,
                                Err(err) => {
                                    log_warn(
                                        "host",
                                        &format!("无损帧格式转换异常: {err}"),
                                    );
                                    exact_encoder.reset_baseline();
                                    let _ = out_tx.send(EncodedPacket::Skipped {
                                        epoch,
                                        need_epoch_bump: true,
                                    });
                                    continue;
                                }
                            };
                            let frame = ExactFrame {
                                epoch,
                                seq,
                                display_id,
                                width: captured.width,
                                height: captured.height,
                                rgb24,
                            };
                            let packets = match exact_encoder.encode(&frame) {
                                Ok(pkts) => pkts,
                                Err(err) => {
                                    log_warn(
                                        "host",
                                        &format!("无损帧编码瞬态异常，已重置基线: {err}"),
                                    );
                                    exact_encoder.reset_baseline();
                                    let _ = out_tx.send(EncodedPacket::Skipped {
                                        epoch,
                                        need_epoch_bump: true,
                                    });
                                    continue;
                                }
                            };
                            let mut records = Vec::with_capacity(packets.len());
                            let mut wire_len = 0usize;
                            let mut encode_ok = true;
                            for pkt in packets {
                                match SessionMessage::Exact(pkt).encode() {
                                    Ok(bytes) => {
                                        wire_len += bytes.len();
                                        records.push(bytes);
                                    }
                                    Err(_) => {
                                        encode_ok = false;
                                        break;
                                    }
                                }
                            }
                            if !encode_ok {
                                exact_encoder.reset_baseline();
                                let _ = out_tx.send(EncodedPacket::Skipped {
                                    epoch,
                                    need_epoch_bump: true,
                                });
                                continue;
                            }
                            if timing_enabled {
                                timing_frames = timing_frames.saturating_add(1);
                                let elapsed = timing_last_log.elapsed();
                                if elapsed >= Duration::from_secs(1) {
                                    let fps = f64::from(timing_frames) / elapsed.as_secs_f64();
                                    eprintln!(
                                        "[zr-host] Exact {}x{} cap_age={}ms enc={}ms wire={:.1}KB fps={fps:.1}",
                                        frame.width,
                                        frame.height,
                                        cap_age_ms,
                                        t_start.elapsed().as_millis(),
                                        wire_len as f64 / 1024.0,
                                    );
                                    timing_frames = 0;
                                    timing_last_log = Instant::now();
                                }
                            }
                            if out_tx.send(EncodedPacket::Exact { epoch, records }).is_err() {
                                break;
                            }
                        }
                    }
                }
            })
            .ok();
        Self {
            cmd_tx,
            out_rx,
            thread,
        }
    }

    fn send(&self, cmd: EncodeCmd) {
        let _ = self.cmd_tx.send(cmd);
    }

    fn shutdown(&mut self) {
        let _ = self.cmd_tx.send(EncodeCmd::Shutdown);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for HostEncoderWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

    let mut host_guard = HostSessionGuard::enter(
        toggles.privacy_mode_on_connect,
        toggles.privacy_style.clone(),
        toggles.mute_audio_on_connect,
        toggles.lock_on_disconnect,
        event_tx,
    );
    if host_guard.is_privacy_active() {
        let _ = send_msg(
            &mut ch,
            &SessionMessage::HostActionResult {
                ok: true,
                message: "隐私模式已开启（被控端已自动启用，仅本次远控有效）".into(),
            },
        )
        .await;
    }
    let mut encoder = HostEncoderWorker::spawn();
    let mut encoder_busy = false;
    let mut media_mode = MediaMode::Auto;
    let mut last_was_motion = false;
    let mut last_motion_frame: Option<ciri_platform::capture::LiveFrame> = None;
    let mut force_settle = false;
    let mut epoch: u64 = 1;
    let mut seq: u64 = 0;
    let mut in_flight_frames: u8 = 0;
    let mut last_frame_sent_at = Instant::now();
    let mut force_send_last_good = false;

    let mut tick = tokio::time::interval(Duration::from_millis(8));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_policy_check = Instant::now();
    let wait = Duration::from_secs(15);

    let (aux_tx, mut aux_rx) = mpsc::unbounded_channel::<SessionMessage>();
    let mut host_term = crate::remote_terminal::HostTerminalManager::new(aux_tx.clone());
    let mut host_tunnels = crate::port_forward::HostTunnelManager::new(aux_tx);

    enum HostClipEvent {
        Files(Vec<std::path::PathBuf>),
        Text(String),
    }
    let (host_clip_tx, mut host_clip_rx) = mpsc::unbounded_channel::<HostClipEvent>();
    let _host_clip_guard = if can_clip_read || can_file_download {
        let poll_ms = if cfg!(any(target_os = "windows", target_os = "macos")) {
            150
        } else {
            400
        };
        let handle = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(poll_ms));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut last_seq = ciri_wayland_grab::clipboard_sequence_number();
            loop {
                interval.tick().await;
                if let Some(seq) = ciri_wayland_grab::clipboard_sequence_number() {
                    if last_seq == Some(seq) {
                        continue;
                    }
                    last_seq = Some(seq);
                }
                if can_file_download {
                    if let Ok(Ok(files)) =
                        tokio::task::spawn_blocking(read_system_clipboard_files_blocking).await
                    {
                        if !files.is_empty() {
                            if host_clip_tx.send(HostClipEvent::Files(files)).is_err() {
                                break;
                            }
                            // File managers on Linux/Windows/macOS also expose file paths as
                            // plain text; skip text polling when a file drop list is active so
                            // `ClipboardText` never overwrites the remote file clipboard.
                            continue;
                        }
                    }
                }
                if can_clip_read {
                    if let Ok(Ok(text)) =
                        tokio::task::spawn_blocking(read_system_clipboard_blocking).await
                    {
                        if !text.is_empty() && host_clip_tx.send(HostClipEvent::Text(text)).is_err()
                        {
                            break;
                        }
                    }
                }
            }
        });
        Some(AbortOnDrop(vec![handle]))
    } else {
        None
    };

    loop {
        tokio::select! {
            biased;
            Some(out_msg) = aux_rx.recv() => {
                if send_msg(&mut ch, &out_msg).await.is_err() {
                    break;
                }
            }
            Some(encoded) = encoder.out_rx.recv() => {
                encoder_busy = false;
                match encoded {
                    EncodedPacket::H264 { epoch: pkt_epoch, msg, captured } => {
                        if pkt_epoch == epoch {
                            if send_msg(&mut ch, &msg).await.is_err() {
                                break;
                            }
                            last_was_motion = true;
                            last_motion_frame = Some(captured);
                            in_flight_frames = in_flight_frames.saturating_add(1);
                            last_frame_sent_at = Instant::now();
                        }
                    }
                    EncodedPacket::Exact { epoch: pkt_epoch, records } => {
                        if pkt_epoch == epoch {
                            if ch.send_batch(&records).await.is_err() {
                                break;
                            }
                            last_was_motion = false;
                            last_motion_frame = None;
                            in_flight_frames = in_flight_frames.saturating_add(1);
                            last_frame_sent_at = Instant::now();
                        }
                    }
                    EncodedPacket::Skipped { epoch: pkt_epoch, need_epoch_bump } => {
                        if pkt_epoch == epoch && need_epoch_bump {
                            epoch += 1;
                        }
                    }
                }
                frame_notify.notify_one();
            }
            Some(clip_ev) = host_clip_rx.recv() => {
                match clip_ev {
                    HostClipEvent::Files(files) if can_file_download => {
                        if host_file_tracker.observe_local(&files) {
                            let batch_id = next_host_clip_batch_id;
                            next_host_clip_batch_id = next_host_clip_batch_id.saturating_add(1);
                            if let Ok(plan) = plan_clipboard_batch(&files, batch_id) {
                                if !plan.items.is_empty() {
                                    if plan.is_speculative {
                                        pending_host_offer = None;
                                        let mut rel_paths = Vec::with_capacity(plan.items.len());
                                        let mut all_ok = true;
                                        for (local_path, rel_path) in plan.items {
                                            let tid = next_pull_id;
                                            next_pull_id = next_pull_id.saturating_add(1);
                                            if send_file_stream(
                                                &mut ch,
                                                tid,
                                                &local_path,
                                                rel_path.clone(),
                                            )
                                            .await
                                            .is_err()
                                            {
                                                all_ok = false;
                                                break;
                                            }
                                            rel_paths.push(rel_path);
                                        }
                                        if all_ok && !rel_paths.is_empty() {
                                            let _ = send_msg(
                                                &mut ch,
                                                &SessionMessage::ClipboardFileBatchCommit {
                                                    batch_id,
                                                    rel_paths,
                                                },
                                            )
                                            .await;
                                        }
                                    } else {
                                        let file_count = plan.items.len() as u32;
                                        let total_bytes = plan.total_bytes;
                                        let summary = plan.summary.clone();
                                        pending_host_offer = Some((batch_id, plan));
                                        let _ = send_msg(
                                            &mut ch,
                                            &SessionMessage::ClipboardFileOffer {
                                                offer_id: batch_id,
                                                file_count,
                                                total_bytes,
                                                summary,
                                            },
                                        )
                                        .await;
                                    }
                                }
                            }
                        }
                    }
                    HostClipEvent::Text(text) if can_clip_read => {
                        if host_clip_tracker.observe_local(&text) {
                            let _ = send_msg(&mut ch, &SessionMessage::ClipboardText { text }).await;
                        }
                    }
                    _ => {}
                }
            }
            msg_res = recv_msg(&mut ch, wait) => {
                match msg_res {
                    Ok(SessionMessage::AckFrame { epoch: ack_ep, seq: ack_seq }) => {
                        if ack_ep == 0 && ack_seq == 0 {
                            continue;
                        }
                        encoder.send(EncodeCmd::AckExact {
                            epoch: ack_ep,
                            seq: ack_seq,
                        });
                        in_flight_frames = in_flight_frames.saturating_sub(1);
                        frame_notify.notify_one();
                    }
                    Ok(SessionMessage::NeedFull) => {
                        encoder.send(EncodeCmd::ResetExact);
                        #[cfg(feature = "h264")]
                        encoder.send(EncodeCmd::ResetH264);
                        last_was_motion = false;
                        last_motion_frame = None;
                        force_settle = true;
                        epoch += 1;
                        in_flight_frames = 0;
                        force_send_last_good = true;
                        frame_notify.notify_one();
                    }
                    Ok(SessionMessage::SetMediaMode { mode }) => {
                        media_mode = mode;
                        in_flight_frames = 0;
                        force_send_last_good = true;
                        match mode {
                            MediaMode::Exact => {
                                encoder.send(EncodeCmd::ResetExact);
                                last_was_motion = false;
                                last_motion_frame = None;
                                force_settle = false;
                                epoch += 1;
                            }
                            MediaMode::Motion => {
                                #[cfg(feature = "h264")]
                                encoder.send(EncodeCmd::RequestKeyframe);
                                force_settle = false;
                            }
                            MediaMode::Auto => {
                                #[cfg(feature = "h264")]
                                encoder.send(EncodeCmd::RequestKeyframe);
                                last_was_motion = true;
                                force_settle = false;
                            }
                        }
                        frame_notify.notify_one();
                    }
                    Ok(SessionMessage::SetMaxEdge { max_edge }) => {
                        #[cfg(feature = "h264")]
                        encoder.send(EncodeCmd::SetMaxEdge(max_edge));
                        #[cfg(not(feature = "h264"))]
                        let _ = max_edge;
                        if media_mode != MediaMode::Exact {
                            last_was_motion = true;
                        }
                        in_flight_frames = 0;
                        force_send_last_good = true;
                        frame_notify.notify_one();
                    }
                    Ok(SessionMessage::RequestStream { stream_index }) => {
                        let next = stream_index as usize;
                        if next < descriptors.len() {
                            if next != active_idx {
                                active_idx = next;
                                backend.set_active(active_idx);
                            }
                            encoder.send(EncodeCmd::ResetExact);
                            #[cfg(feature = "h264")]
                            encoder.send(EncodeCmd::ResetH264);
                            last_was_motion = false;
                            last_motion_frame = None;
                            force_settle = false;
                            epoch += 1;
                            in_flight_frames = 0;
                            force_send_last_good = true;
                            frame_notify.notify_one();
                        }
                    }
                    Ok(SessionMessage::PointerAbs { stream_node_id, x, y }) if can_input => {
                        backend.move_pointer_absolute(stream_node_id, x, y).await;
                    }
                    Ok(SessionMessage::PointerButton { button, down }) if can_input => {
                        backend.pointer_button(button, down).await;
                    }
                    Ok(SessionMessage::PointerAxis { dx, dy }) if can_input => {
                        backend.pointer_axis(dx, dy).await;
                    }
                    Ok(SessionMessage::KeySym { keysym, down }) if can_input => {
                        backend.keyboard_keysym(keysym, down).await;
                    }
                    Ok(SessionMessage::ReleaseAllInput) if can_input => {
                        backend.release_all().await;
                    }
                    Ok(
                        msg @ (SessionMessage::ClipboardText { .. }
                        | SessionMessage::ClipboardPullReq
                        | SessionMessage::FileListReq { .. }
                        | SessionMessage::FileSendBegin { .. }
                        | SessionMessage::FileChunk { .. }
                        | SessionMessage::FileChunkZstd { .. }
                        | SessionMessage::FilePullReq { .. }
                        | SessionMessage::ClipboardFileBatchCommit { .. }),
                    ) => {
                        let is_clip_write = matches!(msg, SessionMessage::ClipboardText { .. });
                        handle_host_aux_message(
                            msg,
                            &mut ch,
                            &decision,
                            &mut active_upload,
                            &mut next_pull_id,
                            &mut host_clip_tracker,
                            &mut host_file_tracker,
                        )
                        .await?;
                        if is_clip_write {
                            while host_clip_rx.try_recv().is_ok() {}
                        }
                    }
                    Ok(SessionMessage::ClipboardFilePull { offer_id }) if can_file_download => {
                        if let Some((oid, plan)) = pending_host_offer.take() {
                            if oid == offer_id {
                                let mut rel_paths = Vec::with_capacity(plan.items.len());
                                let mut all_ok = true;
                                for (local_path, rel_path) in plan.items {
                                    let tid = next_pull_id;
                                    next_pull_id = next_pull_id.saturating_add(1);
                                    if send_file_stream(
                                        &mut ch,
                                        tid,
                                        &local_path,
                                        rel_path.clone(),
                                    )
                                    .await
                                    .is_err()
                                    {
                                        all_ok = false;
                                        break;
                                    }
                                    rel_paths.push(rel_path);
                                }
                                if all_ok && !rel_paths.is_empty() {
                                    let _ = send_msg(
                                        &mut ch,
                                        &SessionMessage::ClipboardFileBatchCommit {
                                            batch_id: oid,
                                            rel_paths,
                                        },
                                    )
                                    .await;
                                }
                            } else {
                                pending_host_offer = Some((oid, plan));
                            }
                        }
                    }
                    Ok(SessionMessage::HostAction { action }) => {
                        let (ok, message) = match action {
                            HostActionKind::LockScreen => {
                                if !toggles.allow_remote_unlock {
                                    (false, "被控端未开启远程锁屏/解锁权限".into())
                                } else {
                                    match tokio::task::spawn_blocking(lock_host_screen).await {
                                        Ok(Ok(m)) => (true, m),
                                        Ok(Err(e)) => (false, e),
                                        Err(e) => (false, format!("执行失败: {e}")),
                                    }
                                }
                            }
                            HostActionKind::UnlockScreen => {
                                if !toggles.allow_remote_unlock {
                                    (false, "被控端未开启远程锁屏/解锁权限".into())
                                } else {
                                    match tokio::task::spawn_blocking(unlock_host_screen).await {
                                        Ok(Ok(m)) => (true, m),
                                        Ok(Err(e)) => (false, e),
                                        Err(e) => (false, format!("执行失败: {e}")),
                                    }
                                }
                            }
                            HostActionKind::SetPrivacyMode(enabled) => {
                                match host_guard.set_privacy(enabled) {
                                    Ok(m) => (true, m),
                                    Err(e) => (false, e),
                                }
                            }
                        };
                        let _ = send_msg(&mut ch, &SessionMessage::HostActionResult { ok, message }).await;
                    }
                    Ok(SessionMessage::TerminalOpen { session_id, .. }) => {
                        host_term.open(session_id, toggles.allow_terminal);
                    }
                    Ok(SessionMessage::TerminalInput { session_id, data }) => {
                        if toggles.allow_terminal {
                            host_term.write_input(session_id, data);
                        }
                    }
                    Ok(SessionMessage::TerminalResize { .. }) => {}
                    Ok(SessionMessage::TerminalClose { session_id }) => {
                        host_term.close(session_id);
                    }
                    Ok(SessionMessage::TunnelOpen {
                        tunnel_id,
                        target_host,
                        target_port,
                    }) => {
                        host_tunnels.open(
                            tunnel_id,
                            target_host,
                            target_port,
                            toggles.allow_port_forward,
                        );
                    }
                    Ok(SessionMessage::TunnelData { tunnel_id, data }) => {
                        if toggles.allow_port_forward {
                            host_tunnels.write_data(tunnel_id, data);
                        }
                    }
                    Ok(SessionMessage::TunnelClose { tunnel_id, .. }) => {
                        host_tunnels.close(tunnel_id);
                    }
                    Ok(_) => {}
                    Err(err) if matches!(err.downcast_ref::<SecureError>(), Some(SecureError::Timeout)) => {
                        continue;
                    }
                    Err(_) => break,
                }
            }
            _ = async {
                tokio::select! {
                    _ = frame_notify.notified() => {}
                    _ = tick.tick() => {}
                }
            } => {
                if last_policy_check.elapsed() >= Duration::from_millis(250) {
                    last_policy_check = Instant::now();
                    let latest_store = load_or_init_policy(&policy_path)?;
                    if !latest_store.is_decision_still_valid(&decision, now_epoch_ms()) {
                        let reason = if latest_store.global_paused {
                            "host policy paused"
                        } else {
                            "grant revoked"
                        };
                        let _ = send_msg(
                            &mut ch,
                            &SessionMessage::RevokeNotice { reason: reason.into() },
                        )
                        .await;
                        break;
                    }
                }
                if encoder_busy {
                    continue;
                }
                // Exact lossless diffing requires strictly 1 frame in flight so encoder `acked.seq`
                // always matches decoder `front.seq` (preventing `base sequence mismatch`).
                let max_in_flight = if media_mode == MediaMode::Exact {
                    1
                } else {
                    MAX_IN_FLIGHT_FRAMES
                };
                if in_flight_frames >= max_in_flight {
                    if last_frame_sent_at.elapsed() >= Duration::from_secs(2) {
                        in_flight_frames = 0;
                        encoder.send(EncodeCmd::ResetExact);
                        #[cfg(feature = "h264")]
                        encoder.send(EncodeCmd::RequestKeyframe);
                        epoch += 1;
                    } else {
                        continue;
                    }
                }
                let desc = &descriptors[active_idx];
                let mut settle_now = false;
                let captured = if let Some(f) = backend.try_take_latest(active_idx)? {
                    force_send_last_good = false;
                    f
                } else if force_send_last_good {
                    let Some(f) = backend.last_good(active_idx)? else {
                        continue;
                    };
                    force_send_last_good = false;
                    f
                } else if last_was_motion && in_flight_frames == 0 && force_settle {
                    let Some(f) = last_motion_frame.take() else {
                        last_was_motion = false;
                        force_settle = false;
                        continue;
                    };
                    settle_now = true;
                    force_settle = false;
                    f
                } else {
                    continue;
                };

                #[cfg(feature = "h264")]
                let send_h264 = !settle_now && media_mode != MediaMode::Exact;
                #[cfg(not(feature = "h264"))]
                let send_h264 = false;

                seq += 1;
                if !send_h264 && settle_now {
                    epoch += 1;
                }
                let force_idr = send_h264 && !last_was_motion;
                encoder_busy = true;
                encoder.send(EncodeCmd::Frame {
                    captured,
                    epoch,
                    seq,
                    display_id: desc.mapping_id.clone(),
                    use_h264: send_h264,
                    settle_now,
                    force_idr,
                });
            }
        }
    }

    encoder.shutdown();
    if let Some(inc) = active_upload {
        inc.cleanup();
    }
    backend.close().await;
    Ok(())
}

