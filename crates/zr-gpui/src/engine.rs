use std::collections::BTreeSet;
#[cfg(target_os = "linux")]
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use gpui::RenderImage;
use image::{Frame as ImageFrame, ImageBuffer, Rgba};
use zr_access::{
    authorized_receive_root, evaluate_effective_permissions, generate_temp_password,
    resolve_whitelisted_path, AccessRequest, AuthAttemptGuard, Capability, EvalContext,
    FixedPasswordHash, GrantRecord, GrantState, SceneKind, SessionMode,
};
#[cfg(target_os = "linux")]
use zr_capture::MultiPipeWireCapture;
#[cfg(all(target_os = "linux", feature = "h264"))]
use zr_media::H264Encoder;
#[cfg(target_os = "linux")]
use zr_media::{ExactFrame, ExactTileEncoder, MOTION_DIRTY_TILE_THRESHOLD};
#[cfg(feature = "h264")]
use zr_media::H264Decoder;
use zr_media::{
    ExactPacket, ExactTileDecoder, FileEntryMeta, HostActionKind, MediaMode, SessionMessage,
    StreamDescriptor,
};
use zr_relay::{
    ed25519_fingerprint, ed25519_fingerprint_hex, handshake_initiator, handshake_responder,
    HbbsClient, RelayConfig, SecureChannel, SecureError,
};
#[cfg(target_os = "linux")]
use zr_wayland::{
    open_portal_session, PortalPersistTarget, PortalSessionOptions, PortalStreamInfo,
    PortalTokenStore,
};
use smallvec::SmallVec;
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Handle as TokioHandle;
use tokio::sync::mpsc;

use crate::diagnostics::{log_error, log_info, log_trace, log_warn};
use crate::host_control::{lock_host_screen, unlock_host_screen, HostSessionGuard};
use crate::storage::{
    default_identity_path, default_policy_path, load_or_create_identity, load_or_init_policy,
    now_epoch_ms, os_username, parse_fingerprint_hex, AppSettings, ConnectionProfile,
};
use crate::transfer::{
    list_whitelisted_for_peer, read_system_clipboard_blocking, send_file_stream,
    write_system_clipboard_blocking, HostPolicyToggles, IncomingFileTransfer,
};

#[derive(Clone, Debug)]
pub enum ConnectTarget {
    LocalLoopback,
    Profile(ConnectionProfile),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameCodec {
    #[cfg(feature = "h264")]
    H264,
    Exact,
}

impl FrameCodec {
    pub fn label(self) -> &'static str {
        match self {
            #[cfg(feature = "h264")]
            Self::H264 => "H.264",
            Self::Exact => "4K 无损",
        }
    }
}

#[derive(Clone)]
pub struct PresentedFrame {
    pub image: Arc<RenderImage>,
    pub codec: FrameCodec,
    pub stream_index: u32,
    pub orig_width: u32,
    pub orig_height: u32,
    pub coded_width: u32,
    pub coded_height: u32,
    pub wire_bytes: usize,
    pub captured_at_ms: Option<u64>,
    pub decoded_at_ms: u64,
    pub decode_ms: u32,
}

#[derive(Clone, Debug)]
pub enum SessionNotice {
    Connecting(String),
    Ready {
        peer_fp: String,
        streams: Vec<StreamDescriptor>,
        active_stream_index: u32,
        can_input: bool,
    },
    RemoteClipboard(String),
    RemoteFileList {
        rel_path: String,
        entries: Vec<FileEntryMeta>,
        error: Option<String>,
    },
    FileTransferStatus {
        ok: bool,
        message: String,
    },
    HostActionResult {
        ok: bool,
        message: String,
    },
    Disconnected(String),
    Error(String),
}

#[derive(Default)]
pub struct SessionMailbox {
    pub latest_frame: Option<PresentedFrame>,
    pub notices: Vec<SessionNotice>,
}

pub enum EngineCommand {
    SwitchStream(u32),
    SetMediaMode(MediaMode),
    SetMaxEdge(u32),
    RequestRefresh,
    PointerAbs { node_id: u32, x: f64, y: f64 },
    PointerButton { button: i32, down: bool },
    PointerAxis { dx: f64, dy: f64 },
    KeySym { keysym: i32, down: bool },
    ReleaseAllInput,
    PushClipboard(String),
    PullClipboard,
    ListRemoteFiles(String),
    UploadFile {
        local_path: PathBuf,
        remote_rel_path: String,
    },
    DownloadFile {
        remote_rel_path: String,
        local_dest: PathBuf,
    },
    HostAction(HostActionKind),
    Stop,
}

pub struct ActiveSessionHandle {
    pub cmd_tx: mpsc::UnboundedSender<EngineCommand>,
    tokio: TokioHandle,
    controller_task: tokio::task::JoinHandle<()>,
    host_task: Option<tokio::task::JoinHandle<()>>,
}

impl ActiveSessionHandle {
    pub fn send(&self, cmd: EngineCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn stop(self) {
        let _ = self.cmd_tx.send(EngineCommand::Stop);
        let ctrl = self.controller_task;
        let host = self.host_task;
        self.tokio.spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            ctrl.abort();
            if let Some(h) = host {
                tokio::time::sleep(Duration::from_millis(500)).await;
                h.abort();
            }
        });
    }
}

#[derive(Clone, Debug)]
pub enum HostServiceEvent {
    Status(String),
    TempPasswordRotated(String),
    PrivacyCurtain(bool),
}

pub struct HostAuthState {
    pub allow_temp_password: bool,
    pub temp_password: String,
    pub rotate_temp_on_disconnect: bool,
    pub fixed_password_enabled: bool,
    pub fixed_password_hash: Option<FixedPasswordHash>,
    pub guard: AuthAttemptGuard,
}

impl HostAuthState {
    pub fn from_settings(settings: &AppSettings, temp_password: String) -> Self {
        Self {
            allow_temp_password: settings.allow_temp_password,
            temp_password,
            rotate_temp_on_disconnect: settings.rotate_temp_on_disconnect,
            fixed_password_enabled: settings.fixed_password_enabled,
            fixed_password_hash: settings.fixed_password_hash.clone(),
            guard: AuthAttemptGuard::default(),
        }
    }

    pub fn sync_from_settings(&mut self, settings: &AppSettings) {
        self.allow_temp_password = settings.allow_temp_password;
        self.rotate_temp_on_disconnect = settings.rotate_temp_on_disconnect;
        self.fixed_password_enabled = settings.fixed_password_enabled;
        self.fixed_password_hash = settings.fixed_password_hash.clone();
    }

    pub fn set_temp_password(&mut self, temp_password: String) {
        self.temp_password = temp_password;
    }

    pub fn verify(&mut self, peer_fp: &str, candidate: &str) -> std::result::Result<(), String> {
        let temp_ref = if self.allow_temp_password && !self.temp_password.is_empty() {
            Some(self.temp_password.as_str())
        } else {
            None
        };
        let fixed_ref = if self.fixed_password_enabled {
            self.fixed_password_hash.as_ref()
        } else {
            None
        };
        if temp_ref.is_none() && fixed_ref.is_none() {
            return Err("被控端未启用任何访问密码".into());
        }
        self.guard
            .verify(peer_fp, candidate, temp_ref, fixed_ref)
            .map(|_| ())
            .map_err(|reject| reject.message())
    }

    pub fn maybe_rotate_temp_password(&mut self) -> Option<String> {
        if self.rotate_temp_on_disconnect && self.allow_temp_password {
            let next = generate_temp_password();
            self.temp_password = next.clone();
            Some(next)
        } else {
            None
        }
    }
}

pub struct LanHostHandle {
    stop_tx: tokio::sync::oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

impl LanHostHandle {
    pub fn stop(self) {
        let _ = self.stop_tx.send(());
        self.task.abort();
    }
}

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

#[cfg(target_os = "linux")]
fn build_stream_descriptors(streams: &[PortalStreamInfo]) -> Vec<StreamDescriptor> {
    streams
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let (width, height) = s
                .size
                .map_or((0, 0), |(w, h)| (w.max(0) as u32, h.max(0) as u32));
            let (pos_x, pos_y) = s.position.unwrap_or((0, 0));
            StreamDescriptor {
                index: i as u32,
                node_id: s.node_id,
                mapping_id: s
                    .mapping_id
                    .clone()
                    .unwrap_or_else(|| format!("stream-{i}")),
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

fn push_notice(
    mailbox: &Arc<Mutex<SessionMailbox>>,
    wake_tx: &async_channel::Sender<()>,
    notice: SessionNotice,
) {
    if let Ok(mut guard) = mailbox.lock() {
        guard.notices.push(notice);
    }
    let _ = wake_tx.try_send(());
}

fn push_frame(
    mailbox: &Arc<Mutex<SessionMailbox>>,
    wake_tx: &async_channel::Sender<()>,
    frame: PresentedFrame,
) {
    if let Ok(mut guard) = mailbox.lock() {
        guard.latest_frame = Some(frame);
    }
    let _ = wake_tx.try_send(());
}

pub fn start_session(
    tokio: &TokioHandle,
    target: ConnectTarget,
    toggles: HostPolicyToggles,
    mailbox: Arc<Mutex<SessionMailbox>>,
    wake_tx: async_channel::Sender<()>,
) -> ActiveSessionHandle {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();

    match target {
        ConnectTarget::LocalLoopback => {
            let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<Result<(String, String)>>();
            let host_mailbox = mailbox.clone();
            let host_wake = wake_tx.clone();
            let host_task = tokio.spawn(async move {
                if let Err(err) = run_inprocess_loopback_host(ready_tx, toggles).await {
                    push_notice(
                        &host_mailbox,
                        &host_wake,
                        SessionNotice::Error(format!("本机被控端异常: {err}")),
                    );
                }
            });

            let ctrl_mailbox = mailbox.clone();
            let ctrl_wake = wake_tx.clone();
            let controller_task = tokio.spawn(async move {
                push_notice(
                    &ctrl_mailbox,
                    &ctrl_wake,
                    SessionNotice::Connecting("正在准备本机回环预览...".into()),
                );
                let (addr, host_fp) = match ready_rx.await {
                    Ok(Ok(pair)) => pair,
                    Ok(Err(err)) => {
                        push_notice(
                            &ctrl_mailbox,
                            &ctrl_wake,
                            SessionNotice::Error(format!("启动本机预览失败: {err}")),
                        );
                        return;
                    }
                    Err(_) => {
                        push_notice(
                            &ctrl_mailbox,
                            &ctrl_wake,
                            SessionNotice::Error("本机预览服务提前退出".into()),
                        );
                        return;
                    }
                };
                if let Err(err) = run_controller(
                    ControllerEndpoint::Direct(addr),
                    host_fp,
                    String::new(),
                    false,
                    cmd_rx,
                    ctrl_mailbox.clone(),
                    ctrl_wake.clone(),
                )
                .await
                {
                    push_notice(
                        &ctrl_mailbox,
                        &ctrl_wake,
                        SessionNotice::Disconnected(err.to_string()),
                    );
                }
            });

            ActiveSessionHandle {
                cmd_tx,
                tokio: tokio.clone(),
                controller_task,
                host_task: Some(host_task),
            }
        }
        ConnectTarget::Profile(profile) => {
            let ctrl_mailbox = mailbox.clone();
            let ctrl_wake = wake_tx.clone();
            let controller_task = tokio.spawn(async move {
                let endpoint = if let Some(direct) = profile.direct.clone().filter(|s| !s.is_empty())
                {
                    push_notice(
                        &ctrl_mailbox,
                        &ctrl_wake,
                        SessionNotice::Connecting(format!("正在局域网直连 {direct}...")),
                    );
                    ControllerEndpoint::Direct(direct)
                } else {
                    push_notice(
                        &ctrl_mailbox,
                        &ctrl_wake,
                        SessionNotice::Connecting(format!("正在连接 {}...", profile.peer_id)),
                    );
                    ControllerEndpoint::Hbbs {
                        hbbs: profile.hbbs.clone(),
                        relay: profile.relay.clone(),
                        relay_key: profile.relay_key.clone(),
                        peer_id: profile.peer_id.clone(),
                    }
                };
                if let Err(err) = run_controller(
                    endpoint,
                    profile.peer_fp.clone(),
                    profile.password.clone(),
                    false,
                    cmd_rx,
                    ctrl_mailbox.clone(),
                    ctrl_wake.clone(),
                )
                .await
                {
                    push_notice(
                        &ctrl_mailbox,
                        &ctrl_wake,
                        SessionNotice::Disconnected(err.to_string()),
                    );
                }
            });
            ActiveSessionHandle {
                cmd_tx,
                tokio: tokio.clone(),
                controller_task,
                host_task: None,
            }
        }
    }
}

/// Starts a standalone `SessionMode::FileOnly` transfer session (zero screen capture / zero input).
pub fn start_file_only_session(
    tokio: &TokioHandle,
    target: ConnectTarget,
    toggles: HostPolicyToggles,
    mailbox: Arc<Mutex<SessionMailbox>>,
    wake_tx: async_channel::Sender<()>,
) -> ActiveSessionHandle {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    match target {
        ConnectTarget::LocalLoopback => {
            let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<Result<(String, String)>>();
            let host_mailbox = mailbox.clone();
            let host_wake = wake_tx.clone();
            let host_task = tokio.spawn(async move {
                if let Err(err) = run_inprocess_file_only_host(ready_tx, toggles).await {
                    push_notice(
                        &host_mailbox,
                        &host_wake,
                        SessionNotice::Error(format!("本机文件通道异常: {err}")),
                    );
                }
            });
            let ctrl_mailbox = mailbox.clone();
            let ctrl_wake = wake_tx.clone();
            let controller_task = tokio.spawn(async move {
                let Ok(Ok((addr, host_fp))) = ready_rx.await else {
                    push_notice(
                        &ctrl_mailbox,
                        &ctrl_wake,
                        SessionNotice::Error("本机文件服务未启动".into()),
                    );
                    return;
                };
                if let Err(err) = run_controller(
                    ControllerEndpoint::Direct(addr),
                    host_fp,
                    String::new(),
                    true,
                    cmd_rx,
                    ctrl_mailbox.clone(),
                    ctrl_wake.clone(),
                )
                .await
                {
                    push_notice(
                        &ctrl_mailbox,
                        &ctrl_wake,
                        SessionNotice::Disconnected(err.to_string()),
                    );
                }
            });
            ActiveSessionHandle {
                cmd_tx,
                tokio: tokio.clone(),
                controller_task,
                host_task: Some(host_task),
            }
        }
        ConnectTarget::Profile(profile) => {
            let ctrl_mailbox = mailbox.clone();
            let ctrl_wake = wake_tx.clone();
            let controller_task = tokio.spawn(async move {
                let endpoint = if let Some(direct) = profile.direct.clone().filter(|s| !s.is_empty())
                {
                    ControllerEndpoint::Direct(direct)
                } else {
                    ControllerEndpoint::Hbbs {
                        hbbs: profile.hbbs.clone(),
                        relay: profile.relay.clone(),
                        relay_key: profile.relay_key.clone(),
                        peer_id: profile.peer_id.clone(),
                    }
                };
                if let Err(err) = run_controller(
                    endpoint,
                    profile.peer_fp.clone(),
                    profile.password.clone(),
                    true,
                    cmd_rx,
                    ctrl_mailbox.clone(),
                    ctrl_wake.clone(),
                )
                .await
                {
                    push_notice(
                        &ctrl_mailbox,
                        &ctrl_wake,
                        SessionNotice::Disconnected(err.to_string()),
                    );
                }
            });
            ActiveSessionHandle {
                cmd_tx,
                tokio: tokio.clone(),
                controller_task,
                host_task: None,
            }
        }
    }
}

pub fn start_lan_host(
    tokio: &TokioHandle,
    settings: AppSettings,
    auth: Arc<Mutex<HostAuthState>>,
    toggles: Arc<Mutex<HostPolicyToggles>>,
    lan_discoverable: Arc<AtomicBool>,
    event_tx: async_channel::Sender<HostServiceEvent>,
) -> LanHostHandle {
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
    let task = tokio.spawn(async move {
        let _ = event_tx.try_send(HostServiceEvent::Status("正在上线，准备接受远端连接...".into()));
        let res = tokio::select! {
            _ = stop_rx => Ok(()),
            r = run_combined_host(settings, auth, toggles, lan_discoverable, event_tx.clone()) => r,
        };
        match res {
            Ok(()) => {
                let _ = event_tx.try_send(HostServiceEvent::Status("已关闭被控服务".into()));
            }
            Err(err) => {
                let _ = event_tx.try_send(HostServiceEvent::Status(format!("被控服务已停止: {err}")));
            }
        }
    });
    LanHostHandle { stop_tx, task }
}

enum ControllerEndpoint {
    Direct(String),
    Hbbs {
        hbbs: String,
        relay: String,
        relay_key: String,
        peer_id: String,
    },
}

async fn run_controller(
    endpoint: ControllerEndpoint,
    peer_fp_hex: String,
    password: String,
    file_only: bool,
    mut cmd_rx: mpsc::UnboundedReceiver<EngineCommand>,
    mailbox: Arc<Mutex<SessionMailbox>>,
    wake_tx: async_channel::Sender<()>,
) -> Result<()> {
    let ctrl_key = load_or_create_identity(&default_identity_path("controller"))?;
    let expected_host_fp = if peer_fp_hex.trim().is_empty() {
        None
    } else {
        Some(parse_fingerprint_hex(&peer_fp_hex)?)
    };

    let stream = match endpoint {
        ControllerEndpoint::Direct(addr) => {
            log_info("session", &format!("发起直连 {addr} (file_only={file_only})"));
            let tcp = TcpStream::connect(&addr)
                .await
                .with_context(|| format!("连接直连地址失败 {addr}"))?;
            let _ = tcp.set_nodelay(true);
            tcp
        }
        ControllerEndpoint::Hbbs {
            hbbs,
            relay,
            relay_key,
            peer_id,
        } => {
            log_info(
                "session",
                &format!("发起服务器连接 peer={peer_id} server={hbbs} (file_only={file_only})"),
            );
            let client = HbbsClient::new(RelayConfig {
                rendezvous_addr: hbbs,
                relay_addr: relay,
                server_public_key: relay_key,
                timeout: Duration::from_secs(10),
            });
            let (_uuid, tcp) = client.controller_request_relay(&peer_id).await?;
            tcp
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

    loop {
        tokio::select! {
            biased;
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
                    EngineCommand::PointerAbs { node_id, x, y } if can_input => {
                        let _ = send_msg(
                            &mut ch,
                            &SessionMessage::PointerAbs {
                                stream_node_id: node_id,
                                x,
                                y,
                            },
                        )
                        .await;
                    }
                    EngineCommand::PointerButton { button, down } if can_input => {
                        let _ = send_msg(&mut ch, &SessionMessage::PointerButton { button, down }).await;
                    }
                    EngineCommand::PointerAxis { dx, dy } if can_input => {
                        let _ = send_msg(&mut ch, &SessionMessage::PointerAxis { dx, dy }).await;
                    }
                    EngineCommand::KeySym { keysym, down } if can_input => {
                        let _ = send_msg(&mut ch, &SessionMessage::KeySym { keysym, down }).await;
                    }
                    EngineCommand::ReleaseAllInput if can_input => {
                        let _ = send_msg(&mut ch, &SessionMessage::ReleaseAllInput).await;
                    }
                    EngineCommand::PushClipboard(text) => {
                        let _ = send_msg(&mut ch, &SessionMessage::ClipboardText { text }).await;
                    }
                    EngineCommand::PullClipboard => {
                        let _ = send_msg(&mut ch, &SessionMessage::ClipboardPullReq).await;
                    }
                    EngineCommand::HostAction(action) => {
                        let _ = send_msg(&mut ch, &SessionMessage::HostAction { action }).await;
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
                        if let Err(err) =
                            send_file_stream(&mut ch, tid, &local_path, remote_rel_path).await
                        {
                            push_notice(
                                &mailbox,
                                &wake_tx,
                                SessionNotice::FileTransferStatus {
                                    ok: false,
                                    message: format!("上传失败: {err}"),
                                },
                            );
                        }
                    }
                    EngineCommand::DownloadFile {
                        remote_rel_path,
                        local_dest,
                    } => {
                        pending_download_dest = Some(local_dest);
                        let _ = send_msg(
                            &mut ch,
                            &SessionMessage::FilePullReq {
                                rel_path: remote_rel_path,
                            },
                        )
                        .await;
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
                            let wire_bytes = annex_b.len();
                            let t_dec = Instant::now();
                            match h264_decoder.decode_bgra(&annex_b)? {
                                Some(decoded) => {
                                    send_msg(&mut ch, &SessionMessage::AckFrame { epoch, seq })
                                        .await?;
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
                                None => {
                                    send_msg(&mut ch, &SessionMessage::AckFrame { epoch, seq })
                                        .await?;
                                }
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
                                let bgra = rgb24_to_bgra_parallel(&front.rgb24, width, height);
                                send_msg(&mut ch, &SessionMessage::AckFrame { epoch, seq }).await?;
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
                        let dest = pending_download_dest.take().unwrap_or_else(|| {
                            let file_name = std::path::Path::new(&rel_path)
                                .file_name()
                                .map_or_else(|| "download.bin".into(), |n| n.to_os_string());
                            crate::transfer::default_local_transfer_dir().join(file_name)
                        });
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
                        if let Some(mut inc) = active_download.take() {
                            if inc.transfer_id != transfer_id {
                                inc.cleanup();
                                continue;
                            }
                            match inc.push_chunk(offset, &data) {
                                Ok(true) => {
                                    push_notice(
                                        &mailbox,
                                        &wake_tx,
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
                                    active_download = Some(inc);
                                }
                                Err(err) => {
                                    inc.cleanup();
                                    push_notice(
                                        &mailbox,
                                        &wake_tx,
                                        SessionNotice::FileTransferStatus {
                                            ok: false,
                                            message: format!("下载失败: {err}"),
                                        },
                                    );
                                }
                            }
                        }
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
                    SessionMessage::RevokeNotice { reason } => {
                        bail!("会话已被被控端撤销: {reason}");
                    }
                    _ => {}
                }
            }
        }
    }

    if let Some(inc) = active_download {
        inc.cleanup();
    }
    Ok(())
}

fn build_host_decision(
    descriptors: &[StreamDescriptor],
    allow_input: bool,
    toggles: &HostPolicyToggles,
    mode: SessionMode,
    scene: SceneKind,
    host_fp_hex: &str,
    peer_fp_hex: &str,
) -> Result<zr_access::AccessDecision> {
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

async fn handle_host_aux_message(
    msg: SessionMessage,
    ch: &mut SecureChannel<TcpStream>,
    decision: &zr_access::AccessDecision,
    active_upload: &mut Option<IncomingFileTransfer>,
    next_pull_id: &mut u64,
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
            if let Some(mut inc) = active_upload.take() {
                if inc.transfer_id != transfer_id {
                    inc.cleanup();
                    return Ok(());
                }
                match inc.push_chunk(offset, &data) {
                    Ok(true) => {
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
        _ => {}
    }
    Ok(())
}

async fn run_inprocess_file_only_host(
    ready_tx: tokio::sync::oneshot::Sender<Result<(String, String)>>,
    toggles: HostPolicyToggles,
) -> Result<()> {
    let host_key = load_or_create_identity(&default_identity_path("host"))?;
    let host_fp_hex = ed25519_fingerprint_hex(&host_key.verifying_key());
    let ctrl_key = load_or_create_identity(&default_identity_path("controller"))?;
    let expected_ctrl_fp = ed25519_fingerprint(&ctrl_key.verifying_key());

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let bound_addr = listener.local_addr()?.to_string();
    let _ = ready_tx.send(Ok((bound_addr, host_fp_hex.clone())));

    let (tcp, _) = listener.accept().await?;
    let _ = tcp.set_nodelay(true);
    let wait = Duration::from_secs(15);
    let mut ch = handshake_responder(tcp, &host_key, Some(&expected_ctrl_fp), wait).await?;
    let _ = recv_msg(&mut ch, Duration::from_secs(5)).await;
    run_host_file_only_loop(ch, toggles, SceneKind::LanDirect, host_fp_hex, None).await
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

#[cfg(target_os = "linux")]
async fn run_inprocess_loopback_host(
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

    let portal = match open_portal_session(PortalSessionOptions {
        target: PortalPersistTarget::RemoteDesktop,
        token_file: PortalTokenStore::default_path(),
        allow_persist: true,
        allow_multiple: true,
        response_timeout: Duration::from_secs(120),
    })
    .await
    {
        Ok(p) => p,
        Err(err) => {
            let _ = ready_tx.send(Err(err.into()));
            return Ok(());
        }
    };

    let descriptors = build_stream_descriptors(&portal.report.streams);
    if descriptors.is_empty() {
        portal.close().await;
        let _ = ready_tx.send(Err(anyhow::anyhow!("Portal 未返回任何显示器流")));
        return Ok(());
    }

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let bound_addr = listener.local_addr()?.to_string();
    let _ = ready_tx.send(Ok((bound_addr, host_fp_hex.clone())));

    let (tcp, _) = listener.accept().await?;
    let _ = tcp.set_nodelay(true);
    let wait = Duration::from_secs(15);
    let mut ch = match handshake_responder(tcp, &host_key, Some(&expected_ctrl_fp), wait).await {
        Ok(c) => c,
        Err(err) => {
            portal.close().await;
            return Err(err.into());
        }
    };
    let _ = recv_msg(&mut ch, Duration::from_secs(5)).await;

    run_host_session_loop(
        portal,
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

#[cfg(not(target_os = "linux"))]
async fn run_inprocess_loopback_host(
    ready_tx: tokio::sync::oneshot::Sender<Result<(String, String)>>,
    _toggles: HostPolicyToggles,
) -> Result<()> {
    let _ = ready_tx.send(Err(anyhow::anyhow!(
        "当前系统暂未启用本机桌面采集自检（支持作为主控端远程控制或进行文件传输）"
    )));
    Ok(())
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
        #[cfg(target_os = "linux")]
        {
            let portal = match open_portal_session(PortalSessionOptions {
                target: PortalPersistTarget::RemoteDesktop,
                token_file: PortalTokenStore::default_path(),
                allow_persist: true,
                allow_multiple: true,
                response_timeout: Duration::from_secs(120),
            })
            .await
            {
                Ok(p) => p,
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
            let descriptors = build_stream_descriptors(&portal.report.streams);
            if descriptors.is_empty() {
                portal.close().await;
                let _ = send_msg(
                    &mut ch,
                    &SessionMessage::RevokeNotice {
                        reason: "未检测到可用显示器".into(),
                    },
                )
                .await;
                return;
            }
            let _ = event_tx.try_send(HostServiceEvent::Status(format!(
                "远端正在控制本机（{} 块屏幕）",
                descriptors.len()
            )));
            let allow_input = !snap_toggles.view_only_default;
            let _ = run_host_session_loop(
                portal,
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
        #[cfg(not(target_os = "linux"))]
        {
            let reason =
                "当前操作系统被控端暂仅支持文件传输模式（桌面画面采集目前支持 Linux Wayland）";
            let _ = send_msg(
                &mut ch,
                &SessionMessage::RevokeNotice {
                    reason: reason.into(),
                },
            )
            .await;
            let _ = event_tx.try_send(HostServiceEvent::Status(reason.into()));
            return;
        }
    }

    if let Ok(mut guard) = auth.lock() {
        if let Some(new_pw) = guard.maybe_rotate_temp_password() {
            let _ = event_tx.try_send(HostServiceEvent::TempPasswordRotated(new_pw));
        }
    }
}

struct AbortOnDrop(Vec<tokio::task::JoinHandle<()>>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        for handle in &self.0 {
            handle.abort();
        }
    }
}

async fn run_combined_host(
    settings: AppSettings,
    auth: Arc<Mutex<HostAuthState>>,
    toggles: Arc<Mutex<HostPolicyToggles>>,
    lan_discoverable: Arc<AtomicBool>,
    event_tx: async_channel::Sender<HostServiceEvent>,
) -> Result<()> {
    let host_key = load_or_create_identity(&default_identity_path("host"))?;
    let host_fp_hex = ed25519_fingerprint_hex(&host_key.verifying_key());
    let policy_path = default_policy_path();

    let (incoming_tx, mut incoming_rx) = mpsc::channel::<(TcpStream, SceneKind)>(8);
    let mut bg_tasks = AbortOnDrop(Vec::new());
    let mut modes = Vec::new();

    if settings.direct_listen_port > 0 {
        let bind_addr = format!("0.0.0.0:{}", settings.direct_listen_port);
        if let Ok(listener) = TcpListener::bind(&bind_addr).await {
            modes.push(format!("局域网 :{}", settings.direct_listen_port));
            let tx = incoming_tx.clone();
            bg_tasks.0.push(tokio::spawn(async move {
                while let Ok((tcp, _)) = listener.accept().await {
                    if tx.send((tcp, SceneKind::LanDirect)).await.is_err() {
                        break;
                    }
                }
            }));

            let hostname = std::env::var("HOSTNAME")
                .or_else(|_| std::env::var("COMPUTERNAME"))
                .ok()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    std::fs::read_to_string("/etc/hostname")
                        .ok()
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or_else(|| "zireael-host".into());
            let disc_bind = std::net::SocketAddr::from((
                [0, 0, 0, 0],
                crate::lan_discovery::LAN_DISCOVERY_PORT,
            ));
            bg_tasks.0.push(tokio::spawn(crate::lan_discovery::run_lan_responder(
                disc_bind,
                settings.device_id.clone(),
                hostname,
                settings.direct_listen_port,
                lan_discoverable,
            )));
        }
    }

    if settings.has_relay_server() {
        modes.push("服务器在线".into());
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
                    .host_register_and_accept_relay(&device_id, &host_uuid, &host_pk, Duration::ZERO)
                    .await
                {
                    Ok((_uuid, tcp)) => {
                        if tx.send((tcp, SceneKind::Relay)).await.is_err() {
                            break;
                        }
                    }
                    Err(_) => {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                    }
                }
            }
        }));
    }
    drop(incoming_tx);

    if modes.is_empty() {
        bail!("未配置可用服务器地址且直连端口不可用");
    }
    let ready_summary = format!("就绪 · {}", modes.join(" · "));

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

#[cfg(target_os = "linux")]
async fn run_host_session_loop(
    portal: zr_wayland::ActivePortalSession,
    descriptors: Vec<StreamDescriptor>,
    mut ch: SecureChannel<TcpStream>,
    allow_input: bool,
    toggles: HostPolicyToggles,
    scene: SceneKind,
    host_fp_hex: String,
    event_tx: Option<async_channel::Sender<HostServiceEvent>>,
) -> Result<()> {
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
            portal.close().await;
            return Err(err);
        }
    };

    let can_input = decision.allowed.contains(&Capability::Input);
    let mut active_idx = 0usize;
    let mut input = portal.input_controller();
    let mut active_upload: Option<IncomingFileTransfer> = None;
    let mut next_pull_id = 1u64;

    send_msg(
        &mut ch,
        &SessionMessage::HostReady {
            streams: descriptors.clone(),
            active_stream_index: active_idx as u32,
            can_input,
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
    let mut exact_encoder = ExactTileEncoder::new();
    let mut h264_encoder = H264Encoder::default();
    let mut media_mode = MediaMode::Auto;
    let mut last_was_motion = false;
    let mut last_motion_at: Option<Instant> = None;
    let mut last_heavy_motion_at: Option<Instant> = None;
    let mut last_motion_frame: Option<zr_capture::LiveFrame> = None;
    let mut force_settle = false;
    let mut epoch: u64 = 1;
    let mut seq: u64 = 0;
    let mut frame_in_flight = false;
    let mut force_send_last_good = false;

    let pw_fd = portal.pipewire_fd.as_fd().try_clone_to_owned()?;
    let node_ids: Vec<u32> = descriptors.iter().map(|d| d.node_id).collect();
    let frame_notify = Arc::new(tokio::sync::Notify::new());
    let notify_pw = Arc::clone(&frame_notify);
    let capture = MultiPipeWireCapture::start_with_wake(
        pw_fd,
        node_ids,
        active_idx,
        Some(Arc::new(move || notify_pw.notify_one())),
    )?;
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_policy_check = Instant::now();
    let wait = Duration::from_secs(15);

    loop {
        tokio::select! {
            biased;
            msg_res = recv_msg(&mut ch, wait) => {
                match msg_res {
                    Ok(SessionMessage::AckFrame { epoch: ack_ep, seq: ack_seq }) => {
                        exact_encoder.ack_seq(ack_ep, ack_seq);
                        frame_in_flight = false;
                        frame_notify.notify_one();
                    }
                    Ok(SessionMessage::NeedFull) => {
                        exact_encoder.reset_baseline();
                        h264_encoder.reset();
                        last_was_motion = false;
                        last_motion_at = None;
                        last_heavy_motion_at = None;
                        last_motion_frame = None;
                        force_settle = true;
                        epoch += 1;
                        frame_in_flight = false;
                        force_send_last_good = true;
                        frame_notify.notify_one();
                    }
                    Ok(SessionMessage::SetMediaMode { mode }) => {
                        media_mode = mode;
                        frame_in_flight = false;
                        force_send_last_good = true;
                        match mode {
                            MediaMode::Exact => {
                                exact_encoder.reset_baseline();
                                last_was_motion = false;
                                last_motion_at = None;
                                last_heavy_motion_at = None;
                                last_motion_frame = None;
                                force_settle = false;
                                epoch += 1;
                            }
                            MediaMode::Motion => {
                                h264_encoder.request_keyframe();
                                force_settle = false;
                            }
                            MediaMode::Auto => {
                                h264_encoder.request_keyframe();
                                last_was_motion = true;
                                let now = Instant::now();
                                last_motion_at = Some(now);
                                last_heavy_motion_at = Some(now);
                                force_settle = false;
                            }
                        }
                        frame_notify.notify_one();
                    }
                    Ok(SessionMessage::SetMaxEdge { max_edge }) => {
                        h264_encoder.set_max_edge(max_edge);
                        if media_mode != MediaMode::Exact {
                            last_was_motion = true;
                            let now = Instant::now();
                            last_motion_at = Some(now);
                            last_heavy_motion_at = Some(now);
                        }
                        frame_in_flight = false;
                        force_send_last_good = true;
                        frame_notify.notify_one();
                    }
                    Ok(SessionMessage::RequestStream { stream_index }) => {
                        let next = stream_index as usize;
                        if next < descriptors.len() {
                            if next != active_idx {
                                active_idx = next;
                                capture.set_active(active_idx);
                            }
                            exact_encoder.reset_baseline();
                            h264_encoder.reset();
                            last_was_motion = false;
                            last_motion_at = None;
                            last_heavy_motion_at = None;
                            last_motion_frame = None;
                            force_settle = false;
                            epoch += 1;
                            frame_in_flight = false;
                            force_send_last_good = true;
                            frame_notify.notify_one();
                        }
                    }
                    Ok(SessionMessage::PointerAbs { stream_node_id, x, y }) if can_input => {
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
                    Ok(
                        msg @ (SessionMessage::ClipboardText { .. }
                        | SessionMessage::ClipboardPullReq
                        | SessionMessage::FileListReq { .. }
                        | SessionMessage::FileSendBegin { .. }
                        | SessionMessage::FileChunk { .. }
                        | SessionMessage::FilePullReq { .. }),
                    ) => {
                        handle_host_aux_message(
                            msg,
                            &mut ch,
                            &decision,
                            &mut active_upload,
                            &mut next_pull_id,
                        )
                        .await?;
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
                if last_policy_check.elapsed() >= Duration::from_millis(200) {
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
                if frame_in_flight {
                    continue;
                }
                let desc = &descriptors[active_idx];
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
                                .is_some_and(|t| t.elapsed() >= Duration::from_millis(350))))
                {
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

                let mut heavy_motion_this_frame = false;
                let send_h264 = if settle_now || media_mode == MediaMode::Exact {
                    false
                } else if media_mode == MediaMode::Motion {
                    true
                } else if last_was_motion {
                    // Measure actual changed tiles against the last exact baseline or previous
                    // frame so tiny cursor blinks / chat ticks NEVER reset `last_heavy_motion_at`.
                    let dirty = exact_encoder.count_dirty_tiles_capped(
                        epoch,
                        &desc.mapping_id,
                        captured.width,
                        captured.height,
                        &captured.rgb24,
                        MOTION_DIRTY_TILE_THRESHOLD,
                    );
                    let is_heavy = match dirty {
                        None => true,
                        Some(n) => n >= MOTION_DIRTY_TILE_THRESHOLD,
                    };
                    if is_heavy {
                        heavy_motion_this_frame = true;
                        true
                    } else if last_heavy_motion_at
                        .is_none_or(|t| t.elapsed() >= Duration::from_millis(300))
                    {
                        settle_now = true;
                        false
                    } else {
                        true
                    }
                } else {
                    match exact_encoder.count_dirty_tiles_capped(
                        epoch,
                        &desc.mapping_id,
                        captured.width,
                        captured.height,
                        &captured.rgb24,
                        MOTION_DIRTY_TILE_THRESHOLD,
                    ) {
                        None => {
                            heavy_motion_this_frame = true;
                            true
                        }
                        Some(0) => continue,
                        Some(n) if n >= MOTION_DIRTY_TILE_THRESHOLD => {
                            heavy_motion_this_frame = true;
                            true
                        }
                        Some(_) => false,
                    }
                };

                seq += 1;
                if send_h264 {
                    if !last_was_motion {
                        h264_encoder.request_keyframe();
                    }
                    let hf = h264_encoder.encode(
                        &captured.rgb24,
                        captured.width,
                        captured.height,
                        true,
                    )?;
                    let msg = SessionMessage::H264Frame {
                        epoch,
                        seq,
                        captured_at_ms: captured.captured_at_ms,
                        display_id: desc.mapping_id.clone(),
                        orig_width: captured.width,
                        orig_height: captured.height,
                        coded_width: hf.width,
                        coded_height: hf.height,
                        is_keyframe: hf.is_keyframe,
                        annex_b: hf.annex_b,
                    };
                    if send_msg(&mut ch, &msg).await.is_err() {
                        break;
                    }
                    last_was_motion = true;
                    let now = Instant::now();
                    last_motion_at = Some(now);
                    if heavy_motion_this_frame {
                        last_heavy_motion_at = Some(now);
                    }
                    last_motion_frame = Some(captured);
                    frame_in_flight = true;
                    continue;
                }

                if settle_now {
                    exact_encoder.reset_baseline();
                    epoch += 1;
                }
                let frame = ExactFrame {
                    epoch,
                    seq,
                    display_id: desc.mapping_id.clone(),
                    width: captured.width,
                    height: captured.height,
                    rgb24: captured.rgb24.as_ref().clone(),
                };
                let packets = exact_encoder.encode(&frame)?;
                let mut encoded_records = Vec::with_capacity(packets.len());
                for pkt in packets {
                    encoded_records.push(SessionMessage::Exact(pkt).encode()?);
                }
                if ch.send_batch(&encoded_records).await.is_err() {
                    break;
                }
                last_was_motion = false;
                last_motion_at = None;
                last_heavy_motion_at = None;
                last_motion_frame = None;
                frame_in_flight = true;
            }
        }
    }

    if let Some(inc) = active_upload {
        inc.cleanup();
    }
    capture.stop();
    input.release_all().await;
    portal.close().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_auth_state_verifies_temp_and_fixed_and_rotates() {
        let mut settings = AppSettings {
            device_id: "482917305".into(),
            server_addr: String::new(),
            relay_addr: String::new(),
            server_key: String::new(),
            direct_listen_port: 21199,
            lan_discovery_enabled: true,
            lan_discoverable: true,
            allow_temp_password: true,
            rotate_temp_on_disconnect: true,
            fixed_password_enabled: true,
            fixed_password_hash: Some(FixedPasswordHash::from_plaintext("fixed-9876").unwrap()),
            allow_clipboard_read: true,
            allow_clipboard_write: true,
            allow_file_upload: true,
            allow_file_download: true,
            shared_dir: "/tmp".into(),
            dark_theme: false,
            theme_mode: "system".into(),
            default_quality: 1,
            default_media_mode: "auto".into(),
            default_fit_mode: "fit".into(),
            max_fps: 60,
            auto_start_host: true,
            tray_resident: true,
            auto_start_on_login: false,
            privacy_mode_on_connect: false,
            privacy_style: "builtin".into(),
            privacy_wallpaper_path: String::new(),
            privacy_recent_wallpapers: Vec::new(),
            privacy_custom_text: "飞燕远程维护中 · 隐私保护已开启".into(),
            privacy_all_monitors: true,
            privacy_unlock_mode: "shortcut".into(),
            privacy_pin_hash: None,
            lock_on_disconnect: false,
            mute_audio_on_connect: false,
            allow_remote_unlock: true,
            view_only_default: false,
            trace_logging: false,
        };
        let mut auth = HostAuthState::from_settings(&settings, "a7k9m2".into());
        assert!(auth.verify("peer-a", "a7k9m2").is_ok());
        assert!(auth.verify("peer-a", "fixed-9876").is_ok());
        assert!(auth.verify("peer-a", "wrong").is_err());

        let rotated = auth.maybe_rotate_temp_password();
        assert!(rotated.is_some());
        assert!(auth.verify("peer-a", rotated.as_deref().unwrap()).is_ok());

        settings.allow_temp_password = false;
        settings.fixed_password_enabled = false;
        auth.sync_from_settings(&settings);
        assert!(auth.verify("peer-a", "fixed-9876").is_err());
    }

    #[tokio::test]
    async fn abort_on_drop_cancels_child_tasks_on_parent_abort() {
        use std::sync::atomic::{AtomicBool, Ordering};

        struct FlagOnDrop(Arc<AtomicBool>);
        impl Drop for FlagOnDrop {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        let child_dropped = Arc::new(AtomicBool::new(false));
        let flag = child_dropped.clone();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();

        let parent = tokio::spawn(async move {
            let mut guard = AbortOnDrop(Vec::new());
            guard.0.push(tokio::spawn(async move {
                let _drop_guard = FlagOnDrop(flag);
                let _ = started_tx.send(());
                std::future::pending::<()>().await;
            }));
            std::future::pending::<()>().await;
            drop(guard);
        });

        started_rx.await.unwrap();
        parent.abort();
        let _ = parent.await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(child_dropped.load(Ordering::SeqCst));
    }
}
