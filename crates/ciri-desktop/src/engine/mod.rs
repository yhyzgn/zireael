mod controller;
mod host;

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use ciri_access::{generate_temp_password, AuthAttemptGuard, FixedPasswordHash};
use ciri_media::{FileEntryMeta, HostActionKind, MediaMode, SessionMessage, StreamDescriptor};
use ciri_transport::SecureChannel;
use gpui::RenderImage;
use tokio::net::TcpStream;
use tokio::runtime::Handle as TokioHandle;
use tokio::sync::{mpsc, Notify};

use crate::storage::{AppSettings, ConnectionProfile};
use crate::transfer::HostPolicyToggles;

use self::controller::{run_controller, ControllerEndpoint};
use self::host::{run_combined_host, run_inprocess_file_only_host, run_inprocess_loopback_host};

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
        route_label: String,
        streams: Vec<StreamDescriptor>,
        active_stream_index: u32,
        can_input: bool,
    },
    RemoteClipboard(String),
    RemoteClipboardFileOffer {
        offer_id: u64,
        summary: String,
    },
    RemoteFileList {
        rel_path: String,
        entries: Vec<FileEntryMeta>,
        error: Option<String>,
    },
    FileTransferProgress {
        file_name: String,
        is_upload: bool,
        transferred_bytes: u64,
        total_bytes: u64,
        bytes_per_sec: u64,
    },
    FileTransferStatus {
        ok: bool,
        message: String,
    },
    HostActionResult {
        ok: bool,
        message: String,
    },
    TerminalOutput {
        text: String,
    },
    TerminalClosed {
        reason: String,
    },
    PortForwardStatus {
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
    SyncClipboardNow,
    FlushPendingClipboardOffer,
    PullRemoteClipboardOffer(u64),
    ListRemoteFiles(String),
    UploadFile {
        local_path: PathBuf,
        remote_rel_path: String,
    },
    DownloadFile {
        remote_rel_path: String,
        local_dest: PathBuf,
    },
    CancelFileTransfer,
    HostAction(HostActionKind),
    TerminalOpen {
        session_id: u32,
        cols: u16,
        rows: u16,
    },
    TerminalInput {
        session_id: u32,
        data: Vec<u8>,
    },
    TerminalClose {
        session_id: u32,
    },
    StartPortForward {
        local_port: u16,
        remote_host: String,
        remote_port: u16,
    },
    StopPortForward {
        local_port: u16,
    },
    Stop,
}

#[derive(Default)]
pub(super) struct PointerMailbox {
    latest: Mutex<Option<PointerUpdate>>,
    notify: Notify,
}

#[derive(Clone, Copy)]
pub(super) struct PointerUpdate {
    pub node_id: u32,
    pub x: f64,
    pub y: f64,
}

impl PointerMailbox {
    pub(super) fn replace(&self, update: PointerUpdate) {
        if let Ok(mut latest) = self.latest.lock() {
            *latest = Some(update);
        }
        self.notify.notify_one();
    }

    pub(super) fn take(&self) -> Option<PointerUpdate> {
        self.latest.lock().ok().and_then(|mut latest| latest.take())
    }

    pub(super) fn clear(&self) {
        if let Ok(mut latest) = self.latest.lock() {
            *latest = None;
        }
    }

    pub(super) async fn notified(&self) {
        self.notify.notified().await;
    }
}

pub struct ActiveSessionHandle {
    pub cmd_tx: mpsc::UnboundedSender<EngineCommand>,
    pointer_mailbox: Arc<PointerMailbox>,
    file_cancel: Arc<AtomicBool>,
    tokio: TokioHandle,
    controller_task: tokio::task::JoinHandle<()>,
    host_task: Option<tokio::task::JoinHandle<()>>,
}

impl ActiveSessionHandle {
    pub fn send(&self, cmd: EngineCommand) {
        if let EngineCommand::PointerAbs { node_id, x, y } = cmd {
            self.pointer_mailbox.replace(PointerUpdate { node_id, x, y });
            return;
        }
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn cancel_file_transfer(&self) {
        self.file_cancel
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = self.cmd_tx.send(EngineCommand::CancelFileTransfer);
    }

    pub fn clear_pointer(&self) {
        self.pointer_mailbox.clear();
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


pub(super) async fn send_msg(ch: &mut SecureChannel<TcpStream>, msg: &SessionMessage) -> Result<()> {
    let raw = msg.encode()?;
    ch.send(&raw).await?;
    Ok(())
}

pub(super) async fn recv_msg(ch: &mut SecureChannel<TcpStream>, wait: Duration) -> Result<SessionMessage> {
    let raw = ch.recv(wait).await?;
    Ok(SessionMessage::decode(&raw)?)
}

pub(super) fn push_notice(
    mailbox: &Arc<Mutex<SessionMailbox>>,
    wake_tx: &async_channel::Sender<()>,
    notice: SessionNotice,
) {
    if let Ok(mut guard) = mailbox.lock() {
        guard.notices.push(notice);
    }
    let _ = wake_tx.try_send(());
}

pub(super) fn push_frame(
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
    self_device_id: String,
    auto_lan_direct: bool,
    mailbox: Arc<Mutex<SessionMailbox>>,
    wake_tx: async_channel::Sender<()>,
) -> ActiveSessionHandle {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let pointer_mailbox = Arc::new(PointerMailbox::default());
    let file_cancel = Arc::new(AtomicBool::new(false));
    let cancel_ctrl = file_cancel.clone();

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
            let controller_pointer_mailbox = pointer_mailbox.clone();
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
                    cancel_ctrl,
                    controller_pointer_mailbox,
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
                pointer_mailbox,
                file_cancel,
                tokio: tokio.clone(),
                controller_task,
                host_task: Some(host_task),
            }
        }
        ConnectTarget::Profile(profile) => {
            let ctrl_mailbox = mailbox.clone();
            let ctrl_wake = wake_tx.clone();
            let controller_pointer_mailbox = pointer_mailbox.clone();
            let controller_task = tokio.spawn(async move {
                push_notice(
                    &ctrl_mailbox,
                    &ctrl_wake,
                    SessionNotice::Connecting(format!("正在连接 {}...", profile.peer_id)),
                );
                let endpoint = ControllerEndpoint::Hbbs {
                    hbbs: profile.hbbs.clone(),
                    relay: profile.relay.clone(),
                    relay_key: profile.relay_key.clone(),
                    peer_id: profile.peer_id.clone(),
                    self_device_id,
                    auto_lan_direct,
                };
                if let Err(err) = run_controller(
                    endpoint,
                    profile.peer_fp.clone(),
                    profile.password.clone(),
                    false,
                    cmd_rx,
                    cancel_ctrl,
                    controller_pointer_mailbox,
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
                pointer_mailbox,
                file_cancel,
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
    self_device_id: String,
    auto_lan_direct: bool,
    mailbox: Arc<Mutex<SessionMailbox>>,
    wake_tx: async_channel::Sender<()>,
) -> ActiveSessionHandle {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let pointer_mailbox = Arc::new(PointerMailbox::default());
    let file_cancel = Arc::new(AtomicBool::new(false));
    let cancel_ctrl = file_cancel.clone();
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
            let controller_pointer_mailbox = pointer_mailbox.clone();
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
                    cancel_ctrl,
                    controller_pointer_mailbox,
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
                pointer_mailbox,
                file_cancel,
                tokio: tokio.clone(),
                controller_task,
                host_task: Some(host_task),
            }
        }
        ConnectTarget::Profile(profile) => {
            let ctrl_mailbox = mailbox.clone();
            let ctrl_wake = wake_tx.clone();
            let controller_pointer_mailbox = pointer_mailbox.clone();
            let controller_task = tokio.spawn(async move {
                let endpoint = ControllerEndpoint::Hbbs {
                    hbbs: profile.hbbs.clone(),
                    relay: profile.relay.clone(),
                    relay_key: profile.relay_key.clone(),
                    peer_id: profile.peer_id.clone(),
                    self_device_id,
                    auto_lan_direct,
                };
                if let Err(err) = run_controller(
                    endpoint,
                    profile.peer_fp.clone(),
                    profile.password.clone(),
                    true,
                    cmd_rx,
                    cancel_ctrl,
                    controller_pointer_mailbox,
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
                pointer_mailbox,
                file_cancel,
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
            auto_lan_direct: true,
            allow_temp_password: true,
            rotate_temp_on_disconnect: true,
            fixed_password_enabled: true,
            fixed_password_hash: Some(FixedPasswordHash::from_plaintext("fixed-9876").unwrap()),
            allow_clipboard_read: true,
            allow_clipboard_write: true,
            allow_file_upload: true,
            allow_file_download: true,
            allow_terminal: true,
            allow_port_forward: false,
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
            let mut guard = host::AbortOnDrop(Vec::new());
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
