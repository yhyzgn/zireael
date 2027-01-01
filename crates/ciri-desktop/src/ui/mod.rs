mod devices;
mod files;
mod home;
mod settings;
mod sidebar;
mod viewer;
mod widgets;

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    Bounds, ClipboardItem, Context, Entity, FocusHandle, KeyDownEvent, PathPromptOptions, Pixels,
    SharedString, Window, prelude::*, px,
};
use ciri_access::{format_device_id, generate_temp_password, normalize_device_id};
use ciri_media::{FileEntryMeta, MediaMode, StreamDescriptor};
use ciri_wayland_grab::{GrabCapabilities, GrabEvent, WaylandInputGrabber};
use liora_components::{
    Checkbox, Input, PortalLayer, Shell, StatusBar, StatusBarItem, Switch, render_image_preview,
    render_messages, toast_error, toast_info, toast_success, toast_warning,
};
use liora_core::{Config, ThemeMode, ui_font_family};
use liora_icons_lucide::IconName;
use tokio::runtime::Handle as TokioHandle;

use crate::diagnostics::{log_error, log_info, log_trace, log_warn, set_trace_enabled};
use crate::engine::{
    ActiveSessionHandle, ConnectTarget, EngineCommand, FrameCodec, HostAuthState, HostServiceEvent,
    LanHostHandle, PresentedFrame, SessionMailbox, SessionNotice, start_file_only_session,
    start_lan_host, start_session,
};
use crate::storage::{
    AppSettings, ConnectionProfile, HostStatusSnapshot, collect_host_status,
    decode_server_config_code, encode_server_config_code, import_profile_from_json, now_epoch_ms,
    query_devices_online, run_server_diagnostics,
    save_device_profile,
};
use crate::transfer::{HostPolicyToggles, default_local_transfer_dir};
use crate::viewport::{FitMode, ModifierState, RectF, map_pointer_in_viewport};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NavPage {
    Remote,
    Devices,
    Files,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SettingsTab {
    General,
    Display,
    Security,
    Network,
    About,
    Developer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeviceFilter {
    All,
    Favorites,
    Lan,
    Online,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum QualityPreset {
    Fast720,
    Balanced900,
    Sharp1080,
    Exact4K,
}

impl QualityPreset {
    pub(super) fn from_index(idx: u8) -> Self {
        match idx {
            1 => Self::Balanced900,
            2 => Self::Sharp1080,
            3 => Self::Exact4K,
            _ => Self::Fast720,
        }
    }

    pub(super) fn index(self) -> u8 {
        match self {
            Self::Fast720 => 0,
            Self::Balanced900 => 1,
            Self::Sharp1080 => 2,
            Self::Exact4K => 3,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Fast720 => "720p 流畅",
            Self::Balanced900 => "900p 均衡",
            Self::Sharp1080 => "1080p 高清",
            Self::Exact4K => "4K 无损",
        }
    }

    pub(super) fn max_edge(self) -> Option<u32> {
        match self {
            Self::Fast720 => Some(1280),
            Self::Balanced900 => Some(1600),
            Self::Sharp1080 => Some(1920),
            Self::Exact4K => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct FileTransferProgressState {
    pub file_name: String,
    pub is_upload: bool,
    pub transferred_bytes: u64,
    pub total_bytes: u64,
    pub bytes_per_sec: u64,
}

#[derive(PartialEq, Eq)]
enum ScreenMode {
    Shell,
    Viewer,
}

#[derive(Clone)]
pub(super) struct AuthModalState {
    pub profile: ConnectionProfile,
    pub file_only: bool,
    pub error_hint: Option<String>,
}

pub struct ZireaelApp {
    pub(super) tokio: TokioHandle,
    pub(super) focus_handle: FocusHandle,
    pub(super) ui_font: Option<SharedString>,
    screen: ScreenMode,
    pub(super) theme_mode: ThemeMode,
    pub(super) nav: NavPage,
    pub(super) settings_tab: SettingsTab,
    pub(super) dev_mode_unlocked: bool,
    pub(super) about_ver_taps: u8,
    pub(super) device_filter: DeviceFilter,
    pub(super) selected_device_key: Option<String>,

    // Persistent settings & live host auth/policy state
    pub(super) settings: AppSettings,
    pub(super) temp_password: String,
    pub(super) show_temp_password: bool,
    host_auth: Arc<Mutex<HostAuthState>>,
    host_toggles: Arc<Mutex<HostPolicyToggles>>,
    pending_save_profile: Option<(ConnectionProfile, bool)>,

    // Native Liora form & control entities (state survives renders)
    pub(super) quick_target_input: Entity<Input>,
    pub(super) quick_password_input: Entity<Input>,
    pub(super) quick_name_input: Entity<Input>,
    pub(super) quick_remember_checkbox: Entity<Checkbox>,
    pub(super) quick_remember_password: bool,
    pub(super) device_pw_input: Entity<Input>,
    pub(super) server_addr_input: Entity<Input>,
    pub(super) relay_addr_input: Entity<Input>,
    pub(super) server_key_input: Entity<Input>,
    pub(super) fixed_pw_input: Entity<Input>,
    pub(super) privacy_text_input: Entity<Input>,
    pub(super) privacy_pin_input: Entity<Input>,
    pub(super) saved_wallpapers: Vec<PathBuf>,
    pub(super) sw_allow_temp: Entity<Switch>,
    pub(super) sw_rotate_temp: Entity<Switch>,
    pub(super) sw_enable_fixed: Entity<Switch>,
    pub(super) sw_clip_read: Entity<Switch>,
    pub(super) sw_clip_write: Entity<Switch>,
    pub(super) sw_file_upload: Entity<Switch>,
    pub(super) sw_file_download: Entity<Switch>,
    pub(super) sw_privacy_on_connect: Entity<Switch>,
    pub(super) sw_privacy_all_monitors: Entity<Switch>,
    pub(super) sw_lock_on_disconnect: Entity<Switch>,
    pub(super) sw_mute_on_connect: Entity<Switch>,
    pub(super) sw_allow_remote_unlock: Entity<Switch>,
    pub(super) sw_view_only_default: Entity<Switch>,
    pub(super) sw_auto_start_host: Entity<Switch>,
    pub(super) sw_tray_resident: Entity<Switch>,
    pub(super) sw_auto_start_login: Entity<Switch>,
    pub(super) sw_lan_discovery: Entity<Switch>,
    pub(super) sw_lan_discoverable: Entity<Switch>,
    pub(super) sw_auto_lan_direct: Entity<Switch>,
    pub(super) sw_allow_terminal: Entity<Switch>,
    pub(super) sw_allow_port_forward: Entity<Switch>,
    pub(super) sw_trace_logging: Entity<Switch>,
    pub(super) term_cmd_input: Entity<Input>,
    pub(super) pf_local_input: Entity<Input>,
    pub(super) pf_remote_input: Entity<Input>,
    pub(super) term_open: bool,
    pub(super) term_output: String,
    pub(super) active_forwards: Vec<(u16, u16)>,
    pub(super) auth_modal: Option<AuthModalState>,
    pub(super) auth_modal_pw_input: Entity<Input>,
    pub(super) auth_modal_remember: Entity<Checkbox>,
    pub(super) auth_modal_remember_checked: bool,

    // Host & online presence state
    pub(super) status: Option<HostStatusSnapshot>,
    pub(super) online_map: HashMap<String, bool>,
    pub(super) online_checking: bool,
    online_bg_in_flight: bool,
    pub(super) lan_peers: Vec<crate::lan_discovery::DiscoveredLanPeer>,
    pub(super) lan_scanning: bool,
    lan_bg_in_flight: bool,
    pub(super) diag_running: bool,
    pub(super) lan_host: Arc<Mutex<Option<LanHostHandle>>>,
    pub(super) lan_discoverable: Arc<AtomicBool>,
    pub(super) lan_host_status: Option<String>,
    host_event_tx: async_channel::Sender<HostServiceEvent>,
    host_last_status: Arc<Mutex<Option<String>>>,

    // Dedicated file transfer session
    pub(super) file_session: Option<ActiveSessionHandle>,
    file_mailbox: Arc<Mutex<SessionMailbox>>,
    pub(super) local_file_dir: PathBuf,
    pub(super) local_files: Vec<FileEntryMeta>,
    pub(super) remote_rel_path: String,
    pub(super) remote_files: Vec<FileEntryMeta>,
    pub(super) file_transfer_progress: Option<FileTransferProgressState>,

    // Active remote viewer session
    pub(super) session: Option<ActiveSessionHandle>,
    pub(super) last_target: Option<ConnectTarget>,
    pub(super) viewer_disconnected: bool,
    pub(super) control_center_open: bool,
    pub(super) quality_preset: QualityPreset,
    pub(super) last_h264_preset: QualityPreset,
    mailbox: Arc<Mutex<SessionMailbox>>,
    wake_tx: async_channel::Sender<()>,
    pub(super) streams: Vec<StreamDescriptor>,
    pub(super) active_stream_index: u32,
    pub(super) can_input: bool,
    pub(super) input_muted: bool,
    pub(super) remote_privacy_active: bool,
    pub(super) peer_fp_short: String,
    pub(super) peer_label: String,
    pub(super) peer_os_kind: crate::os_icon::OsKind,
    pub(super) viewer_banner: String,
    pub(super) media_mode: MediaMode,
    pub(super) fit_mode: FitMode,
    pub(super) pan_x_frac: f32,
    pub(super) pan_y_frac: f32,
    pub(super) mod_state: ModifierState,
    pub(super) stage_toast: Option<(bool, String, Instant)>,

    // Native cross-platform exclusive keyboard/pointer grab (Right Ctrl releases to local)
    grabber: Option<WaylandInputGrabber>,
    pub(super) grab_caps: GrabCapabilities,
    pub(super) grab_requested: bool,
    pub(super) shortcuts_inhibited: bool,
    pub(super) pointer_confine_wanted: bool,
    pub(super) pointer_confined: bool,
    pub(super) stage_hovered: bool,

    // Live frame + honest HUD metrics
    pub(super) current_frame: Option<PresentedFrame>,
    frame_times: VecDeque<Instant>,
    pub(super) fps: f32,
    pub(super) last_e2e_ms: u64,
    pub(super) last_decode_ms: u32,
    pub(super) last_wire_bytes: usize,
    pub(super) last_codec: Option<FrameCodec>,
    pub(super) canvas_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(super) last_pointer_sent: Instant,
    timing_enabled: bool,
}

impl ZireaelApp {
    pub fn new(tokio: TokioHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let ui_font = ui_font_family(cx);

        let settings = AppSettings::load_or_init();
        let (
            lan_host,
            host_auth,
            host_toggles,
            lan_discoverable,
            host_event_tx,
            host_event_rx,
            host_last_status,
        ) = if cx.has_global::<crate::tray::HostRuntimeGlobal>() {
            let g = cx.global::<crate::tray::HostRuntimeGlobal>();
            (
                g.lan_host.clone(),
                g.host_auth.clone(),
                g.host_toggles.clone(),
                g.lan_discoverable.clone(),
                g.event_tx.clone(),
                g.event_rx.clone(),
                g.last_status.clone(),
            )
        } else {
            let fallback_pw = generate_temp_password();
            let (tx, rx) = async_channel::bounded::<HostServiceEvent>(16);
            (
                Arc::new(Mutex::new(None)),
                Arc::new(Mutex::new(HostAuthState::from_settings(
                    &settings,
                    fallback_pw,
                ))),
                Arc::new(Mutex::new(settings.to_policy_toggles())),
                Arc::new(AtomicBool::new(settings.lan_discoverable)),
                tx,
                rx,
                Arc::new(Mutex::new(None)),
            )
        };
        let temp_password = host_auth
            .lock()
            .map(|g| g.temp_password.clone())
            .unwrap_or_else(|_| generate_temp_password());
        let initial_host_status = host_last_status.lock().ok().and_then(|g| g.clone());
        let theme_mode = match settings.resolved_theme_key() {
            "light" => ThemeMode::Light,
            "dark" => ThemeMode::Dark,
            _ => ThemeMode::System,
        };
        widgets::apply_zireael_theme(window, cx, theme_mode);

        let quality_preset = QualityPreset::from_index(settings.default_quality);
        let last_h264_preset = if quality_preset == QualityPreset::Exact4K {
            QualityPreset::Balanced900
        } else {
            quality_preset
        };
        let initial_media_mode = match settings.default_media_mode.as_str() {
            "motion" => MediaMode::Motion,
            "exact" => MediaMode::Exact,
            _ => MediaMode::Auto,
        };
        let initial_fit_mode = if settings.default_fit_mode == "actual" {
            FitMode::Actual
        } else {
            FitMode::Fit
        };

        let weak = cx.entity().downgrade();

        // Native Liora Inputs
        let weak_enter_target = weak.clone();
        let quick_target_input = cx.new(|cx| {
            Input::new("", cx)
                .id("quick-target-input")
                .placeholder("例如 482 917 305")
                .clearable(true)
                .on_change(|val, cx| {
                    let formatted = crate::storage::format_device_id_input(val);
                    if formatted != val {
                        let entity = cx.entity().downgrade();
                        cx.defer(move |cx| {
                            let _ = entity.update(cx, |input, cx| {
                                input.set_value(formatted, cx);
                            });
                        });
                    }
                })
                .on_enter(move |_input, _val, window, cx| {
                    let weak = weak_enter_target.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.connect_from_quick_form(false, window, cx);
                        });
                    });
                })
        });

        let weak_enter_pw = weak.clone();
        let quick_password_input = cx.new(|cx| {
            Input::new("", cx)
                .id("quick-password-input")
                .placeholder("输入对方的临时密码或固定密码")
                .password()
                .on_enter(move |_input, _val, window, cx| {
                    let weak = weak_enter_pw.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.connect_from_quick_form(false, window, cx);
                        });
                    });
                })
        });

        let quick_name_input = cx.new(|cx| {
            Input::new("", cx)
                .id("quick-name-input")
                .placeholder("选填，如 工作室主机")
                .clearable(true)
        });

        let weak_rem = weak.clone();
        let quick_remember_checkbox = cx.new(|cx| {
            Checkbox::new(false, cx)
                .label("记住密码（连接成功后自动保存到设备列表）")
                .on_change(move |checked, _w, cx| {
                    let _ = weak_rem.update(cx, |this, cx| {
                        this.quick_remember_password = checked;
                        cx.notify();
                    });
                })
        });

        let device_pw_input = cx.new(|cx| {
            Input::new("", cx)
                .id("device-pw-input")
                .placeholder("未保存密码的设备将使用此处输入的密码进行连接")
                .password()
        });

        let server_addr_input = cx.new(|cx| {
            Input::new(settings.server_addr.clone(), cx)
                .id("server-addr-input")
                .placeholder("例如 192.168.1.10:21116")
                .clearable(true)
        });
        let relay_addr_input = cx.new(|cx| {
            Input::new(settings.relay_addr.clone(), cx)
                .id("relay-addr-input")
                .placeholder("例如 192.168.1.10:21117")
                .clearable(true)
        });
        let server_key_input = cx.new(|cx| {
            Input::new(settings.server_key.clone(), cx)
                .id("server-key-input")
                .placeholder("与服务端 ZR_RELAY_KEY 保持一致（公网必填，内网免密钥可留空）")
                .clearable(true)
        });
        let fixed_pw_input = cx.new(|cx| {
            Input::new("", cx)
                .id("fixed-pw-input")
                .placeholder("输入新的固定密码（至少 6 位）")
                .password()
        });
        let privacy_text_input = cx.new(|cx| {
            Input::new(settings.privacy_custom_text.clone(), cx)
                .id("disp-privacy-text")
                .placeholder("例如：飞燕远程维护中 · 隐私保护已开启")
                .clearable(true)
        });
        let privacy_pin_input = cx.new(|cx| {
            Input::new("", cx)
                .id("disp-privacy-pin")
                .placeholder("输入至少 4 位独立隐私解锁密码")
                .password()
        });
        let saved_wallpapers = ordered_saved_wallpapers(&settings);

        // Native Liora Switches
        let sw_allow_temp = make_switch(
            "sw-allow-temp",
            settings.allow_temp_password,
            weak.clone(),
            |this, checked, cx| {
                this.settings.allow_temp_password = checked;
                this.persist_settings_and_sync(cx);
                let fixed_on = this.settings.fixed_password_enabled
                    && this.settings.fixed_password_hash.is_some();
                if !checked && !fixed_on {
                    this.notify_warning("当前未启用任何访问密码，远端将无法连接本机", cx);
                } else {
                    this.notify_success(
                        if checked {
                            "已启用临时随机密码"
                        } else {
                            "已关闭临时随机密码"
                        },
                        cx,
                    );
                }
            },
            cx,
        );
        let sw_rotate_temp = make_switch(
            "sw-rotate-temp",
            settings.rotate_temp_on_disconnect,
            weak.clone(),
            |this, checked, cx| {
                this.settings.rotate_temp_on_disconnect = checked;
                this.persist_settings_and_sync(cx);
                this.notify_info(
                    if checked {
                        "已开启断开连接后自动刷新临时密码"
                    } else {
                        "已关闭自动刷新临时密码"
                    },
                    cx,
                );
            },
            cx,
        );
        let sw_enable_fixed = make_switch(
            "sw-enable-fixed",
            settings.fixed_password_enabled && settings.fixed_password_hash.is_some(),
            weak.clone(),
            |this, checked, cx| {
                if checked && this.settings.fixed_password_hash.is_none() {
                    // Defer reverting `Switch` until Liora's click listener releases its entity lease.
                    let sw = this.sw_enable_fixed.clone();
                    cx.defer(move |cx| {
                        sw.update(cx, |s, cx| s.set_checked(false, cx));
                    });
                    this.notify_warning("请先在下方设置至少 6 位固定密码后再启用", cx);
                    return;
                }
                this.settings.fixed_password_enabled = checked;
                this.persist_settings_and_sync(cx);
                if !checked && !this.settings.allow_temp_password {
                    this.notify_warning("当前未启用任何访问密码，远端将无法连接本机", cx);
                } else {
                    this.notify_success(
                        if checked {
                            "已启用固定密码"
                        } else {
                            "已关闭固定密码"
                        },
                        cx,
                    );
                }
            },
            cx,
        );
        let sw_clip_read = make_switch(
            "sw-clip-read",
            settings.allow_clipboard_read,
            weak.clone(),
            |this, checked, cx| {
                this.settings.allow_clipboard_read = checked;
                this.persist_settings_and_sync(cx);
                this.notify_info(
                    if checked {
                        "已允许远端读取本机剪贴板"
                    } else {
                        "已禁止远端读取本机剪贴板"
                    },
                    cx,
                );
            },
            cx,
        );
        let sw_clip_write = make_switch(
            "sw-clip-write",
            settings.allow_clipboard_write,
            weak.clone(),
            |this, checked, cx| {
                this.settings.allow_clipboard_write = checked;
                this.persist_settings_and_sync(cx);
                this.notify_info(
                    if checked {
                        "已允许远端写入本机剪贴板"
                    } else {
                        "已禁止远端写入本机剪贴板"
                    },
                    cx,
                );
            },
            cx,
        );
        let sw_file_upload = make_switch(
            "sw-file-upload",
            settings.allow_file_upload,
            weak.clone(),
            |this, checked, cx| {
                this.settings.allow_file_upload = checked;
                this.persist_settings_and_sync(cx);
                this.notify_info(
                    if checked {
                        "已允许远端向本机上传文件"
                    } else {
                        "已禁止远端向本机上传文件"
                    },
                    cx,
                );
            },
            cx,
        );
        let sw_file_download = make_switch(
            "sw-file-download",
            settings.allow_file_download,
            weak.clone(),
            |this, checked, cx| {
                this.settings.allow_file_download = checked;
                this.persist_settings_and_sync(cx);
                this.notify_info(
                    if checked {
                        "已允许远端从本机下载文件"
                    } else {
                        "已禁止远端从本机下载文件"
                    },
                    cx,
                );
            },
            cx,
        );
        let sw_privacy_on_connect = make_switch(
            "sw-privacy-on-connect",
            settings.privacy_mode_on_connect,
            weak.clone(),
            |this, checked, cx| {
                this.settings.privacy_mode_on_connect = checked;
                this.persist_settings_and_sync(cx);
                this.notify_info(
                    if checked {
                        "已开启被控隐私模式（远端接入时自动遮罩本机屏幕，断开自动恢复）"
                    } else {
                        "已关闭被控隐私模式"
                    },
                    cx,
                );
            },
            cx,
        );
        let sw_privacy_all_monitors = make_switch(
            "sw-privacy-all-monitors",
            settings.privacy_all_monitors,
            weak.clone(),
            |this, checked, cx| {
                this.settings.privacy_all_monitors = checked;
                this.persist_settings_and_sync(cx);
                this.notify_info(
                    if checked {
                        "已开启多屏幕统一显示隐私幕布"
                    } else {
                        "已切换为仅主屏显示隐私幕布"
                    },
                    cx,
                );
            },
            cx,
        );
        let sw_lock_on_disconnect = make_switch(
            "sw-lock-on-disconnect",
            settings.lock_on_disconnect,
            weak.clone(),
            |this, checked, cx| {
                this.settings.lock_on_disconnect = checked;
                this.persist_settings_and_sync(cx);
                this.notify_info(
                    if checked {
                        "已开启远端断开连接后自动锁屏"
                    } else {
                        "已关闭断开后自动锁屏"
                    },
                    cx,
                );
            },
            cx,
        );
        let sw_mute_on_connect = make_switch(
            "sw-mute-on-connect",
            settings.mute_audio_on_connect,
            weak.clone(),
            |this, checked, cx| {
                this.settings.mute_audio_on_connect = checked;
                this.persist_settings_and_sync(cx);
                this.notify_info(
                    if checked {
                        "已开启被控时静音本机扬声器"
                    } else {
                        "已关闭被控时静音本机扬声器"
                    },
                    cx,
                );
            },
            cx,
        );
        let sw_allow_remote_unlock = make_switch(
            "sw-allow-remote-unlock",
            settings.allow_remote_unlock,
            weak.clone(),
            |this, checked, cx| {
                this.settings.allow_remote_unlock = checked;
                this.persist_settings_and_sync(cx);
                this.notify_info(
                    if checked {
                        "已允许主控端执行远程锁屏与解锁"
                    } else {
                        "已禁止主控端执行远程锁屏与解锁"
                    },
                    cx,
                );
            },
            cx,
        );
        let sw_view_only_default = make_switch(
            "sw-view-only-default",
            settings.view_only_default,
            weak.clone(),
            |this, checked, cx| {
                this.settings.view_only_default = checked;
                this.persist_settings_and_sync(cx);
                this.notify_warning(
                    if checked {
                        "已开启仅观看模式（新接入的远端将无法控制本机键鼠）"
                    } else {
                        "已恢复允许远端键鼠控制"
                    },
                    cx,
                );
            },
            cx,
        );
        let sw_auto_start_host = make_switch(
            "sw-auto-start-host",
            settings.auto_start_host,
            weak.clone(),
            |this, checked, cx| {
                this.settings.auto_start_host = checked;
                this.persist_settings_and_sync(cx);
                this.notify_info(
                    if checked {
                        "下次启动飞燕时将自动开启被控服务"
                    } else {
                        "已关闭启动时自动开启被控"
                    },
                    cx,
                );
            },
            cx,
        );
        let sw_lan_discovery = make_switch(
            "sw-lan-discovery",
            settings.lan_discovery_enabled,
            weak.clone(),
            |this, checked, cx| {
                this.settings.lan_discovery_enabled = checked;
                this.persist_settings_and_sync(cx);
                if checked {
                    this.refresh_lan_discovery(cx);
                    this.notify_info("已开启主动发现局域网设备", cx);
                } else {
                    this.lan_peers.clear();
                    this.lan_scanning = false;
                    this.notify_info("已关闭主动发现局域网设备（不再发送网段探测）", cx);
                }
            },
            cx,
        );
        let sw_lan_discoverable = make_switch(
            "sw-lan-discoverable",
            settings.lan_discoverable,
            weak.clone(),
            |this, checked, cx| {
                this.settings.lan_discoverable = checked;
                this.lan_discoverable.store(checked, Ordering::Relaxed);
                this.persist_settings_and_sync(cx);
                this.notify_info(
                    if checked {
                        "已允许本机被同网段飞燕客户端发现（仅开启被控时响应）"
                    } else {
                        "已关闭局域网被动发现（本机将保持隐身，仅经服务器连接）"
                    },
                    cx,
                );
            },
            cx,
        );
        let sw_auto_lan_direct = make_switch(
            "sw-auto-lan-direct",
            settings.auto_lan_direct,
            weak.clone(),
            |this, checked, cx| {
                this.settings.auto_lan_direct = checked;
                this.persist_settings_and_sync(cx);
                this.notify_info(
                    if checked {
                        "已开启优先 P2P 直连（中继仅作信令，失败自动回落中继）"
                    } else {
                        "已关闭 P2P 直连（全部流量统一经自建中继转发）"
                    },
                    cx,
                );
            },
            cx,
        );
        let sw_allow_terminal = make_switch(
            "sw-allow-terminal",
            settings.allow_terminal,
            weak.clone(),
            |this, checked, cx| {
                this.settings.allow_terminal = checked;
                this.persist_settings_and_sync(cx);
                this.notify_info(
                    if checked {
                        "已允许已授权会话开启零 SSH 远程终端"
                    } else {
                        "已禁用远程终端权限"
                    },
                    cx,
                );
            },
            cx,
        );
        let sw_allow_port_forward = make_switch(
            "sw-allow-port-forward",
            settings.allow_port_forward,
            weak.clone(),
            |this, checked, cx| {
                this.settings.allow_port_forward = checked;
                this.persist_settings_and_sync(cx);
                this.notify_info(
                    if checked {
                        "已允许已授权会话开启加密端口转发（仅限 127.0.0.1 回环目标）"
                    } else {
                        "已关闭加密端口转发权限（Fail-Closed）"
                    },
                    cx,
                );
            },
            cx,
        );
        let weak_term = weak.clone();
        let term_cmd_input = cx.new(|cx| {
            Input::new("", cx)
                .id("viewer-term-cmd")
                .placeholder("输入远端命令并回车，如 uname -a")
                .on_enter(move |_input, _val, window, cx| {
                    let weak = weak_term.clone();
                    window.defer(cx, move |_w, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.send_terminal_command(cx);
                        });
                    });
                })
        });
        let pf_local_input = cx.new(|cx| {
            Input::new("", cx)
                .id("viewer-pf-local")
                .placeholder("本地端口如 18080")
        });
        let pf_remote_input = cx.new(|cx| {
            Input::new("", cx)
                .id("viewer-pf-remote")
                .placeholder("远端端口如 8080")
        });
        let weak_auth_pw = weak.clone();
        let auth_modal_pw_input = cx.new(|cx| {
            Input::new("", cx)
                .id("auth-modal-pw-input")
                .placeholder("输入对方的临时密码或固定密码，回车连接")
                .password()
                .on_enter(move |_input, _val, window, cx| {
                    let weak = weak_auth_pw.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.submit_auth_modal(window, cx);
                        });
                    });
                })
        });
        let weak_auth_rem = weak.clone();
        let auth_modal_remember = cx.new(|cx| {
            Checkbox::new(true, cx)
                .label("记住此设备的访问密码")
                .on_change(move |checked, _w, cx| {
                    let _ = weak_auth_rem.update(cx, |this, cx| {
                        this.auth_modal_remember_checked = checked;
                        cx.notify();
                    });
                })
        });
        let sw_tray_resident = make_switch(
            "sw-tray-resident",
            settings.tray_resident,
            weak.clone(),
            |this, checked, cx| {
                this.settings.tray_resident = checked;
                this.persist_settings_and_sync(cx);
                crate::tray::apply_tray_resident_mode(checked, cx);
                this.notify_info(
                    if checked {
                        "已开启系统托盘常驻（关闭窗口时最小化到托盘）"
                    } else {
                        "已关闭托盘常驻（关闭窗口时将退出应用）"
                    },
                    cx,
                );
            },
            cx,
        );
        let sw_auto_start_login = make_switch(
            "sw-auto-start-login",
            settings.auto_start_on_login,
            weak.clone(),
            |this, checked, cx| {
                this.settings.auto_start_on_login = checked;
                this.persist_settings_and_sync(cx);
                match crate::host_control::sync_autostart_entry(checked) {
                    Ok(msg) => this.notify_success(msg, cx),
                    Err(err) => this.notify_error(err, cx),
                }
            },
            cx,
        );
        let sw_trace_logging = make_switch(
            "sw-trace-logging",
            settings.trace_logging,
            weak.clone(),
            |this, checked, cx| {
                this.settings.trace_logging = checked;
                set_trace_enabled(checked);
                this.persist_settings_and_sync(cx);
                this.notify_info(
                    if checked {
                        "已开启详细 Trace 日志"
                    } else {
                        "已关闭详细 Trace 日志"
                    },
                    cx,
                );
            },
            cx,
        );

        let (wake_tx, wake_rx) = async_channel::bounded::<()>(1);
        let (grabber, grab_rx) = {
            let (grab_tx, grab_rx) = async_channel::bounded::<GrabEvent>(16);
            let grabber = match WaylandInputGrabber::attach(window, move |ev| {
                let _ = grab_tx.try_send(ev);
            }) {
                Ok(g) => Some(g),
                Err(err) => {
                    log_warn("grab", &format!("Input grab attach failed: {err}"));
                    None
                }
            };
            (grabber, grab_rx)
        };
        let mailbox = Arc::new(Mutex::new(SessionMailbox::default()));
        let file_mailbox = Arc::new(Mutex::new(SessionMailbox::default()));

        cx.spawn(async move |this, cx| {
            while wake_rx.recv().await.is_ok() {
                if this.update(cx, |_view, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();

        cx.spawn(async move |this, cx| {
            while let Ok(ev) = grab_rx.recv().await {
                if this
                    .update(cx, |view, cx| view.handle_grab_event(ev, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        cx.spawn(async move |this, cx| {
            while let Ok(ev) = host_event_rx.recv().await {
                if this
                    .update(cx, |view, cx| {
                        match ev {
                            HostServiceEvent::Status(msg) => {
                                log_trace("host", &msg);
                                if let Ok(mut guard) = view.host_last_status.lock() {
                                    *guard = Some(msg.clone());
                                }
                                view.lan_host_status = Some(msg);
                            }
                            HostServiceEvent::TempPasswordRotated(new_pw) => {
                                log_info("host-auth", "断开连接后已自动刷新临时密码");
                                view.temp_password = new_pw;
                            }
                            HostServiceEvent::PrivacyCurtain(enabled) => {
                                if enabled {
                                    let spec = view.current_privacy_spec(false);
                                    crate::privacy_curtain::show_privacy_curtain(spec, cx);
                                } else {
                                    crate::privacy_curtain::hide_privacy_curtain(cx);
                                }
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        cx.observe_window_appearance(window, |view, window, cx| {
            if view.theme_mode == ThemeMode::System {
                widgets::apply_zireael_theme(window, cx, ThemeMode::System);
                cx.notify();
            }
        })
        .detach();

        cx.observe_window_activation(window, |view, window, cx| {
            if !window.is_window_active() {
                if view.shortcuts_inhibited || view.pointer_confined {
                    view.grab_requested = false;
                    view.sync_grab_hardware();
                } else {
                    if let Some(g) = &view.grabber {
                        g.set_pointer_confine(false);
                        g.set_cursor_hidden(false);
                    }
                }
                view.stage_hovered = false;
                view.release_remote_input();
                cx.notify();
            } else {
                if let Some(session) = &view.session {
                    session.send(EngineCommand::SyncClipboardNow);
                }
                if view.grab_requested {
                    view.sync_grab_hardware();
                }
            }
        })
        .detach();

        let mut app = Self {
            tokio,
            focus_handle,
            ui_font,
            screen: ScreenMode::Shell,
            theme_mode,
            nav: NavPage::Remote,
            settings_tab: SettingsTab::General,
            dev_mode_unlocked: cfg!(debug_assertions) || std::env::var_os("SR_DEV").is_some(),
            about_ver_taps: 0,
            device_filter: DeviceFilter::All,
            selected_device_key: None,
            settings,
            temp_password,
            show_temp_password: false,
            host_auth,
            host_toggles,
            pending_save_profile: None,
            quick_target_input,
            quick_password_input,
            quick_name_input,
            quick_remember_checkbox,
            quick_remember_password: false,
            device_pw_input,
            server_addr_input,
            relay_addr_input,
            server_key_input,
            fixed_pw_input,
            privacy_text_input,
            privacy_pin_input,
            saved_wallpapers,
            sw_allow_temp,
            sw_rotate_temp,
            sw_enable_fixed,
            sw_clip_read,
            sw_clip_write,
            sw_file_upload,
            sw_file_download,
            sw_privacy_on_connect,
            sw_privacy_all_monitors,
            sw_lock_on_disconnect,
            sw_mute_on_connect,
            sw_allow_remote_unlock,
            sw_view_only_default,
            sw_auto_start_host,
            sw_tray_resident,
            sw_auto_start_login,
            sw_lan_discovery,
            sw_lan_discoverable,
            sw_auto_lan_direct,
            sw_allow_terminal,
            sw_allow_port_forward,
            sw_trace_logging,
            term_cmd_input,
            pf_local_input,
            pf_remote_input,
            term_open: false,
            term_output: String::new(),
            active_forwards: Vec::new(),
            auth_modal: None,
            auth_modal_pw_input,
            auth_modal_remember,
            auth_modal_remember_checked: true,
            status: None,
            online_map: HashMap::new(),
            online_checking: false,
            online_bg_in_flight: false,
            lan_peers: Vec::new(),
            lan_scanning: false,
            lan_bg_in_flight: false,
            diag_running: false,
            lan_host,
            lan_discoverable,
            lan_host_status: initial_host_status,
            host_event_tx,
            host_last_status,
            file_session: None,
            file_mailbox,
            local_file_dir: default_local_transfer_dir(),
            local_files: Vec::new(),
            remote_rel_path: String::new(),
            remote_files: Vec::new(),
            file_transfer_progress: None,
            session: None,
            last_target: None,
            viewer_disconnected: false,
            control_center_open: false,
            quality_preset,
            last_h264_preset,
            mailbox,
            wake_tx,
            streams: Vec::new(),
            active_stream_index: 0,
            can_input: false,
            input_muted: false,
            remote_privacy_active: false,
            peer_fp_short: String::new(),
            peer_label: String::new(),
            peer_os_kind: crate::os_icon::OsKind::Unknown,
            viewer_banner: "正在连接...".into(),
            media_mode: initial_media_mode,
            fit_mode: initial_fit_mode,
            pan_x_frac: 0.5,
            pan_y_frac: 0.5,
            mod_state: ModifierState::default(),
            stage_toast: None,
            grabber,
            grab_caps: GrabCapabilities::default(),
            grab_requested: false,
            shortcuts_inhibited: false,
            pointer_confine_wanted: true,
            pointer_confined: false,
            stage_hovered: false,
            current_frame: None,
            frame_times: VecDeque::with_capacity(120),
            fps: 0.0,
            last_e2e_ms: 0,
            last_decode_ms: 0,
            last_wire_bytes: 0,
            last_codec: None,
            canvas_bounds: Rc::new(Cell::new(Bounds::default())),
            last_pointer_sent: Instant::now(),
            timing_enabled: std::env::var_os("ZR_TIMING").is_some(),
        };
        app.refresh_local_files();
        app.refresh_status(cx);
        app.start_presence_auto_refresh(cx);
        app
    }

    fn start_presence_auto_refresh(&self, cx: &mut Context<Self>) {
        let tokio = self.tokio.clone();
        let (tx, rx) = async_channel::bounded::<u64>(1);
        tokio.spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(5));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // Skip the immediate 0ms tick because startup already calls refresh_status().
            interval.tick().await;
            let mut tick_count: u64 = 0;
            loop {
                interval.tick().await;
                if tx.is_closed() {
                    break;
                }
                tick_count = tick_count.wrapping_add(1);
                let _ = tx.try_send(tick_count);
            }
        });
        cx.spawn(async move |this, cx| {
            while let Ok(tick_count) = rx.recv().await {
                let alive = this
                    .update(cx, |view, cx| {
                        // Never add background network/UI chatter during an active remote session.
                        if view.session.is_some() {
                            return;
                        }
                        let on_devices_page = view.nav == NavPage::Devices;
                        if on_devices_page || tick_count.is_multiple_of(3) {
                            view.refresh_online_status_inner(true, cx);
                        }
                        if view.settings.lan_discovery_enabled
                            && ((on_devices_page && tick_count.is_multiple_of(2))
                                || (!on_devices_page && tick_count.is_multiple_of(6)))
                        {
                            view.refresh_lan_discovery_inner(true, cx);
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn set_theme_mode(
        &mut self,
        mode: ThemeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.theme_mode = mode;
        self.settings.theme_mode = theme_mode_key(mode).into();
        self.settings.dark_theme = mode == ThemeMode::Dark;
        widgets::apply_zireael_theme(window, cx, mode);
        self.persist_settings_and_sync(cx);
        let label = match mode {
            ThemeMode::System => "跟随系统",
            ThemeMode::Light => "浅色",
            ThemeMode::Dark => "深色",
        };
        self.notify_info(format!("外观主题已切换为「{label}」"), cx);
    }

    pub(super) fn notify_info(&self, msg: impl Into<String>, cx: &mut Context<Self>) {
        let text = msg.into();
        toast_info(text, cx);
        cx.notify();
    }

    pub(super) fn notify_success(&self, msg: impl Into<String>, cx: &mut Context<Self>) {
        let text = msg.into();
        toast_success(text, cx);
        cx.notify();
    }

    pub(super) fn notify_warning(&self, msg: impl Into<String>, cx: &mut Context<Self>) {
        let text = msg.into();
        toast_warning(text, cx);
        cx.notify();
    }

    pub(super) fn notify_error(&self, msg: impl Into<String>, cx: &mut Context<Self>) {
        let text = msg.into();
        log_warn("ui", &text);
        toast_error(text, cx);
        cx.notify();
    }

    pub(super) fn current_privacy_spec(
        &self,
        is_preview: bool,
    ) -> crate::privacy_curtain::PrivacyCurtainSpec {
        use crate::privacy_curtain::PrivacyUnlockPolicy;

        let wp = self.settings.privacy_wallpaper_path.trim();
        let unlock_policy = match self.settings.privacy_unlock_mode.as_str() {
            "fixed_password" => match self.settings.fixed_password_hash.clone() {
                Some(hash) => PrivacyUnlockPolicy::Password {
                    hash,
                    label: "固定密码".into(),
                },
                None => PrivacyUnlockPolicy::Shortcut,
            },
            "custom_pin" => match self.settings.privacy_pin_hash.clone() {
                Some(hash) => PrivacyUnlockPolicy::Password {
                    hash,
                    label: "独立隐私解锁密码".into(),
                },
                None => PrivacyUnlockPolicy::Shortcut,
            },
            _ => PrivacyUnlockPolicy::Shortcut,
        };
        crate::privacy_curtain::PrivacyCurtainSpec {
            use_wallpaper: self.settings.privacy_style == "wallpaper",
            wallpaper_path: (!wp.is_empty()).then(|| PathBuf::from(wp)),
            title_text: self.settings.privacy_custom_text.clone(),
            all_monitors: self.settings.privacy_all_monitors,
            is_preview,
            unlock_policy,
        }
    }

    pub(super) fn save_privacy_pin(&mut self, cx: &mut Context<Self>) {
        let pin = self.privacy_pin_input.read(cx).value().trim().to_owned();
        if pin.chars().count() < 4 {
            self.notify_warning("独立隐私解锁密码至少需要 4 位字符", cx);
            return;
        }
        match ciri_access::FixedPasswordHash::from_plaintext(&pin) {
            Ok(hash) => {
                self.settings.privacy_pin_hash = Some(hash);
                self.settings.privacy_unlock_mode = "custom_pin".into();
                self.privacy_pin_input
                    .update(cx, |inp, cx| inp.set_value("", cx));
                self.persist_settings_and_sync(cx);
                self.notify_success("已设置独立隐私解锁密码（仅存储加盐哈希）", cx);
            }
            Err(err) => {
                self.notify_error(format!("设置隐私解锁密码失败: {err}"), cx);
            }
        }
    }

    pub(super) fn reset_to_recommended_defaults(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.reset_preferences_to_defaults();
        self.theme_mode = ThemeMode::System;
        widgets::apply_zireael_theme(window, cx, ThemeMode::System);
        self.quality_preset = QualityPreset::from_index(self.settings.default_quality);
        self.last_h264_preset = self.quality_preset;
        self.media_mode = MediaMode::Auto;
        self.fit_mode = FitMode::Fit;

        let s = self.settings.clone();
        self.sw_allow_temp
            .update(cx, |sw, cx| sw.set_checked(s.allow_temp_password, cx));
        self.sw_rotate_temp
            .update(cx, |sw, cx| sw.set_checked(s.rotate_temp_on_disconnect, cx));
        self.sw_enable_fixed.update(cx, |sw, cx| {
            sw.set_checked(s.fixed_password_enabled && s.fixed_password_hash.is_some(), cx)
        });
        self.sw_clip_read
            .update(cx, |sw, cx| sw.set_checked(s.allow_clipboard_read, cx));
        self.sw_clip_write
            .update(cx, |sw, cx| sw.set_checked(s.allow_clipboard_write, cx));
        self.sw_file_upload
            .update(cx, |sw, cx| sw.set_checked(s.allow_file_upload, cx));
        self.sw_file_download
            .update(cx, |sw, cx| sw.set_checked(s.allow_file_download, cx));
        self.sw_privacy_on_connect
            .update(cx, |sw, cx| sw.set_checked(s.privacy_mode_on_connect, cx));
        self.sw_privacy_all_monitors
            .update(cx, |sw, cx| sw.set_checked(s.privacy_all_monitors, cx));
        self.sw_lock_on_disconnect
            .update(cx, |sw, cx| sw.set_checked(s.lock_on_disconnect, cx));
        self.sw_mute_on_connect
            .update(cx, |sw, cx| sw.set_checked(s.mute_audio_on_connect, cx));
        self.sw_allow_remote_unlock
            .update(cx, |sw, cx| sw.set_checked(s.allow_remote_unlock, cx));
        self.sw_view_only_default
            .update(cx, |sw, cx| sw.set_checked(s.view_only_default, cx));
        self.sw_auto_start_host
            .update(cx, |sw, cx| sw.set_checked(s.auto_start_host, cx));
        self.sw_tray_resident
            .update(cx, |sw, cx| sw.set_checked(s.tray_resident, cx));
        self.sw_auto_start_login
            .update(cx, |sw, cx| sw.set_checked(s.auto_start_on_login, cx));
        self.sw_lan_discovery
            .update(cx, |sw, cx| sw.set_checked(s.lan_discovery_enabled, cx));
        self.sw_lan_discoverable
            .update(cx, |sw, cx| sw.set_checked(s.lan_discoverable, cx));
        self.sw_auto_lan_direct
            .update(cx, |sw, cx| sw.set_checked(s.auto_lan_direct, cx));
        self.sw_allow_terminal
            .update(cx, |sw, cx| sw.set_checked(s.allow_terminal, cx));
        self.sw_allow_port_forward
            .update(cx, |sw, cx| sw.set_checked(s.allow_port_forward, cx));
        self.lan_discoverable
            .store(s.lan_discoverable, Ordering::Relaxed);
        self.sw_trace_logging
            .update(cx, |sw, cx| sw.set_checked(s.trace_logging, cx));
        self.privacy_text_input
            .update(cx, |inp, cx| inp.set_value(s.privacy_custom_text.clone(), cx));

        set_trace_enabled(s.trace_logging);
        crate::tray::apply_tray_resident_mode(s.tray_resident, cx);
        let _ = crate::host_control::sync_autostart_entry(s.auto_start_on_login);
        self.persist_settings_and_sync(cx);
        self.notify_success("已恢复推荐默认配置（已保留识别码、服务器与固定密码）", cx);
    }

    pub(super) fn save_privacy_visual_settings(&mut self, cx: &mut Context<Self>) {
        self.settings.privacy_custom_text = self.privacy_text_input.read(cx).value().trim().to_owned();
        self.persist_settings_and_sync(cx);
        self.notify_success("隐私幕布配置已保存", cx);
    }

    pub(super) fn pick_privacy_wallpaper(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择隐私幕布壁纸（PNG / JPG / WebP）".into()),
        });
        cx.spawn(async move |this, cx| {
            let picked = match rx.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Ok(None)) => None,
                Ok(Err(err)) => {
                    let _ = this.update(cx, |view, cx| {
                        view.notify_error(format!("无法打开系统文件选择器: {err}"), cx);
                    });
                    return;
                }
                Err(_) => return,
            };
            let Some(src) = picked else {
                return;
            };
            let _ = this.update(cx, |view, cx| {
                match crate::storage::import_privacy_wallpaper(&src) {
                    Ok(managed_path) => {
                        let path_str = managed_path.to_string_lossy().into_owned();
                        view.settings.privacy_wallpaper_path = path_str.clone();
                        view.settings.touch_recent_wallpaper(&path_str);
                        view.settings.privacy_style = "wallpaper".into();
                        view.saved_wallpapers = ordered_saved_wallpapers(&view.settings);
                        view.persist_settings_and_sync(cx);
                        view.notify_success("壁纸已备份到飞燕配置目录并启用", cx);
                    }
                    Err(err) => {
                        view.notify_error(format!("导入壁纸失败: {err}"), cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn select_saved_wallpaper(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let path_str = path.to_string_lossy().into_owned();
        self.settings.privacy_wallpaper_path = path_str.clone();
        self.settings.touch_recent_wallpaper(&path_str);
        self.settings.privacy_style = "wallpaper".into();
        self.saved_wallpapers = ordered_saved_wallpapers(&self.settings);
        self.persist_settings_and_sync(cx);
        self.notify_success("已切换隐私幕布壁纸", cx);
    }

    pub(super) fn remove_saved_wallpaper(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        match crate::storage::delete_saved_wallpaper(&path) {
            Ok(()) => {
                let target_str = path.to_string_lossy().into_owned();
                self.settings
                    .privacy_recent_wallpapers
                    .retain(|p| p != &target_str);
                if self.settings.privacy_wallpaper_path == target_str {
                    self.settings.privacy_wallpaper_path = self
                        .settings
                        .privacy_recent_wallpapers
                        .first()
                        .cloned()
                        .unwrap_or_default();
                }
                self.saved_wallpapers = ordered_saved_wallpapers(&self.settings);
                self.persist_settings_and_sync(cx);
                self.notify_info("已从最近壁纸库移除该图片", cx);
            }
            Err(err) => {
                self.notify_error(format!("删除壁纸失败: {err}"), cx);
            }
        }
    }

    pub(super) fn copy_text(&mut self, label: &str, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.notify_success(format!("已复制{label}"), cx);
    }

    pub(super) fn rotate_temp_password(&mut self, cx: &mut Context<Self>) {
        let next = generate_temp_password();
        self.temp_password = next.clone();
        if let Ok(mut guard) = self.host_auth.lock() {
            guard.set_temp_password(next);
        }
        log_info("host-auth", "用户手动刷新了临时密码");
        self.notify_success("临时密码已更新", cx);
        cx.notify();
    }

    pub(super) fn persist_settings_and_sync(&mut self, cx: &mut Context<Self>) {
        if let Ok(mut auth) = self.host_auth.lock() {
            auth.sync_from_settings(&self.settings);
        }
        if let Ok(mut toggles) = self.host_toggles.lock() {
            *toggles = self.settings.to_policy_toggles();
        }
        if let Err(err) = self.settings.save_atomic() {
            self.notify_error(format!("保存设置失败: {err}"), cx);
        }
        cx.notify();
    }

    pub(super) fn save_network_settings(&mut self, cx: &mut Context<Self>) {
        let server_addr = self.server_addr_input.read(cx).value().trim().to_owned();
        let relay_addr = self.relay_addr_input.read(cx).value().trim().to_owned();
        let server_key = self.server_key_input.read(cx).value().trim().to_owned();

        self.settings.server_addr = server_addr;
        self.settings.relay_addr = relay_addr;
        self.settings.server_key = server_key;
        self.persist_settings_and_sync(cx);
        log_info(
            "network",
            &format!(
                "已更新网络配置 server={} relay={}",
                self.settings.server_addr, self.settings.relay_addr
            ),
        );

        let warn_public_no_key = self.settings.server_key.is_empty()
            && (crate::storage::is_public_server_addr(&self.settings.server_addr)
                || crate::storage::is_public_server_addr(&self.settings.relay_addr));

        if self.is_host_running() {
            if let Ok(mut guard) = self.lan_host.lock() {
                if let Some(old) = guard.take() {
                    old.stop();
                }
            }
            self.start_host_service();
            if warn_public_no_key {
                self.notify_warning(
                    "网络配置已保存，但公网地址未填写访问密钥，强烈建议配置 ZR_RELAY_KEY",
                    cx,
                );
            } else {
                self.notify_success("网络配置已保存，并已重连服务器", cx);
            }
        } else if warn_public_no_key {
            self.notify_warning(
                "网络配置已保存，但公网地址未填写访问密钥，强烈建议配置 ZR_RELAY_KEY",
                cx,
            );
        } else {
            self.notify_success("网络配置已保存", cx);
        }
        self.refresh_online_status(cx);
        cx.notify();
    }

    pub(super) fn is_host_running(&self) -> bool {
        self.lan_host.lock().map(|g| g.is_some()).unwrap_or(false)
    }

    pub(super) fn device_online_state(&self, peer_id: &str) -> Option<bool> {
        let normalized = normalize_device_id(peer_id);
        if !normalized.is_empty() && normalized == normalize_device_id(&self.settings.device_id) {
            let paused = self.status.as_ref().is_some_and(|s| s.global_paused);
            return Some(self.is_host_running() && !paused);
        }
        if let Some(true) = self.online_map.get(&normalized).copied() {
            return Some(true);
        }
        if !normalized.is_empty()
            && self
                .lan_peers
                .iter()
                .any(|p| normalize_device_id(&p.device_id) == normalized)
        {
            return Some(true);
        }
        self.online_map.get(&normalized).copied()
    }

    pub(super) fn toggle_host_service(&mut self, cx: &mut Context<Self>) {
        let my_id = normalize_device_id(&self.settings.device_id);
        let stopped_old = self.lan_host.lock().ok().and_then(|mut g| g.take());
        if let Some(old) = stopped_old {
            old.stop();
            log_info("host", "用户已关闭被控服务");
            self.lan_host_status = Some("已关闭被控服务".into());
            if let Ok(mut guard) = self.host_last_status.lock() {
                *guard = Some("已关闭被控服务".into());
            }
            self.online_map.insert(my_id, false);
            self.notify_info("已停止接受远端连接", cx);
            cx.notify();
            return;
        }
        if self.status.as_ref().is_some_and(|s| s.global_paused) {
            self.notify_error("已全局暂停接入，请先在「设置中心 → 安全与密码」恢复", cx);
            return;
        }
        if !self.settings.allow_temp_password
            && !(self.settings.fixed_password_enabled && self.settings.fixed_password_hash.is_some())
        {
            self.notify_error("请先在「设置中心 → 安全与密码」启用临时密码或固定密码", cx);
            return;
        }
        self.start_host_service();
        self.online_map.insert(my_id, true);
        log_info("host", "用户已开启被控服务");
        self.notify_success("已开启被控，其他设备现在可以连接本机", cx);
        cx.notify();
    }

    fn start_host_service(&mut self) {
        self.lan_discoverable
            .store(self.settings.lan_discoverable, Ordering::Relaxed);
        let handle = start_lan_host(
            &self.tokio,
            self.settings.clone(),
            self.host_auth.clone(),
            self.host_toggles.clone(),
            self.lan_discoverable.clone(),
            self.host_event_tx.clone(),
        );
        if let Ok(mut guard) = self.lan_host.lock() {
            *guard = Some(handle);
        }
    }

    pub(super) fn connect_from_quick_form(
        &mut self,
        file_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw_target = self.quick_target_input.read(cx).value().trim().to_owned();
        if raw_target.is_empty() {
            self.notify_error("请输入远端机器识别码", cx);
            return;
        }
        if raw_target.contains(':') || raw_target.parse::<std::net::IpAddr>().is_ok() {
            self.notify_error("仅支持通过机器识别码连接，请勿输入 IP 或端口号", cx);
            return;
        }
        let peer_id = normalize_device_id(&raw_target);
        if peer_id.is_empty() {
            self.notify_error("请输入有效的远端机器识别码", cx);
            return;
        }
        let password = self.quick_password_input.read(cx).value().trim().to_owned();
        if password.is_empty() {
            self.notify_error("请输入访问密码", cx);
            return;
        }
        let custom_name = self.quick_name_input.read(cx).value().trim().to_owned();

        if !self.settings.has_relay_server() {
            self.notify_error(
                "未配置服务器地址，请先在「设置中心 → 网络」填写自建服务器地址",
                cx,
            );
            return;
        }

        let display_name = if !custom_name.is_empty() {
            custom_name
        } else {
            ciri_access::format_device_id(&peer_id)
        };

        let existing_fp = self
            .status
            .as_ref()
            .and_then(|s| {
                s.devices
                    .iter()
                    .find(|d| d.device_key().eq_ignore_ascii_case(&peer_id))
                    .map(|d| d.peer_fp.clone())
            })
            .unwrap_or_default();

        let profile = ConnectionProfile {
            name: display_name,
            hbbs: self.settings.server_addr.clone(),
            relay: self.settings.relay_addr.clone(),
            relay_key: self.settings.server_key.clone(),
            peer_id,
            peer_fp: existing_fp,
            direct: None,
            password,
            favorite: false,
            last_connected_ms: now_epoch_ms(),
            os_kind: String::new(),
        };

        self.pending_save_profile = Some((profile.clone(), self.quick_remember_password));
        if file_only {
            self.nav = NavPage::Files;
            self.start_file_channel(ConnectTarget::Profile(profile), cx);
        } else {
            self.start_viewer(ConnectTarget::Profile(profile), window, cx);
        }
    }

    pub(super) fn export_server_config_to_clipboard(&mut self, cx: &mut Context<Self>) {
        let server_addr = self.server_addr_input.read(cx).value().trim().to_owned();
        let relay_addr = self.relay_addr_input.read(cx).value().trim().to_owned();
        let server_key = self.server_key_input.read(cx).value().trim().to_owned();
        match encode_server_config_code(
            &server_addr,
            &relay_addr,
            &server_key,
            self.settings.auto_lan_direct,
        ) {
            Ok(code) => {
                cx.write_to_clipboard(ClipboardItem::new_string(code));
                self.notify_success("已编码并导出服务器配置码（zr1:...）到剪贴板", cx);
            }
            Err(err) => {
                self.notify_error(format!("导出失败: {err}"), cx);
            }
        }
    }

    pub(super) fn import_from_clipboard(&mut self, cx: &mut Context<Self>) {
        let text = cx.read_from_clipboard().and_then(|item| item.text());
        match text {
            Some(raw) => {
                if raw.trim().starts_with("zr1:") {
                    match decode_server_config_code(&raw) {
                        Ok(share) => {
                            self.settings.server_addr = share.s.clone();
                            self.settings.relay_addr = share.r.clone();
                            self.settings.server_key = share.k.clone();
                            self.settings.auto_lan_direct = share.p;
                            self.server_addr_input
                                .update(cx, |i, cx| i.set_value(share.s, cx));
                            self.relay_addr_input
                                .update(cx, |i, cx| i.set_value(share.r, cx));
                            self.server_key_input
                                .update(cx, |i, cx| i.set_value(share.k, cx));
                            self.sw_auto_lan_direct
                                .update(cx, |sw, cx| sw.set_checked(share.p, cx));
                            self.persist_settings_and_sync(cx);
                            if self.is_host_running() {
                                if let Ok(mut guard) = self.lan_host.lock() {
                                    if let Some(old) = guard.take() {
                                        old.stop();
                                    }
                                }
                                self.start_host_service();
                            }
                            self.notify_success("已解码并导入服务器配置", cx);
                            self.refresh_online_status(cx);
                            cx.notify();
                        }
                        Err(err) => {
                            self.notify_error(format!("导入配置码失败: {err}"), cx);
                        }
                    }
                    return;
                }
                match import_profile_from_json(&raw) {
                    Ok(prof) => {
                        if !prof.hbbs.trim().is_empty() && !prof.relay.trim().is_empty() {
                            self.settings.server_addr = prof.hbbs.clone();
                            self.settings.relay_addr = prof.relay.clone();
                            self.settings.server_key = prof.relay_key.clone();
                            self.server_addr_input
                                .update(cx, |i, cx| i.set_value(prof.hbbs.clone(), cx));
                            self.relay_addr_input
                                .update(cx, |i, cx| i.set_value(prof.relay.clone(), cx));
                            self.server_key_input
                                .update(cx, |i, cx| i.set_value(prof.relay_key.clone(), cx));
                            self.persist_settings_and_sync(cx);
                        }
                        self.notify_success(format!("已导入配置「{}」", prof.name), cx);
                        self.refresh_status(cx);
                    }
                    Err(err) => {
                        self.notify_error(format!("导入失败: {err}"), cx);
                    }
                }
            }
            None => {
                self.notify_error("剪贴板为空", cx);
            }
        }
    }

    pub(super) fn refresh_status(&mut self, cx: &mut Context<Self>) {
        let tokio = self.tokio.clone();
        let (tx, rx) = async_channel::bounded(1);
        tokio.spawn(async move {
            let res = collect_host_status().await;
            let _ = tx.send(res).await;
        });
        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv().await {
                let _ = this.update(cx, |view, cx| {
                    match res {
                        Ok(snap) => {
                            view.status = Some(snap);
                            view.refresh_online_status(cx);
                        }
                        Err(err) => view.notify_error(format!("读取本机状态失败: {err}"), cx),
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn refresh_lan_discovery(&mut self, cx: &mut Context<Self>) {
        self.refresh_lan_discovery_inner(false, cx);
    }

    fn refresh_lan_discovery_inner(&mut self, silent: bool, cx: &mut Context<Self>) {
        if !self.settings.lan_discovery_enabled {
            let changed = !self.lan_peers.is_empty() || self.lan_scanning;
            self.lan_peers.clear();
            self.lan_scanning = false;
            self.lan_bg_in_flight = false;
            if changed || !silent {
                cx.notify();
            }
            return;
        }
        if self.lan_scanning || self.lan_bg_in_flight {
            return;
        }
        if silent {
            self.lan_bg_in_flight = true;
        } else {
            self.lan_scanning = true;
            cx.notify();
        }
        let self_id = self.settings.device_id.clone();
        let tokio = self.tokio.clone();
        let (tx, rx) = async_channel::bounded(1);
        tokio.spawn(async move {
            let peers = crate::lan_discovery::probe_lan_peers(
                &self_id,
                crate::lan_discovery::default_broadcast_target(),
                Duration::from_millis(650),
            )
            .await;
            let _ = tx.send(peers).await;
        });
        cx.spawn(async move |this, cx| {
            if let Ok(peers) = rx.recv().await {
                let _ = this.update(cx, |view, cx| {
                    if silent {
                        view.lan_bg_in_flight = false;
                    } else {
                        view.lan_scanning = false;
                    }
                    let changed = view.lan_peers != peers;
                    if changed {
                        view.lan_peers = peers;
                    }
                    if changed || !silent {
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn refresh_online_status(&mut self, cx: &mut Context<Self>) {
        self.refresh_online_status_inner(false, cx);
    }

    fn refresh_online_status_inner(&mut self, silent: bool, cx: &mut Context<Self>) {
        let devices = self
            .status
            .as_ref()
            .map_or_else(Vec::new, |s| s.devices.clone());
        if devices.is_empty() || !self.settings.has_relay_server() {
            return;
        }
        if self.online_checking || self.online_bg_in_flight {
            return;
        }
        if silent {
            self.online_bg_in_flight = true;
        } else {
            self.online_checking = true;
            cx.notify();
        }
        let settings = self.settings.clone();
        let tokio = self.tokio.clone();
        let (tx, rx) = async_channel::bounded(1);
        tokio.spawn(async move {
            let map = query_devices_online(&settings, &devices).await;
            let _ = tx.send(map).await;
        });
        cx.spawn(async move |this, cx| {
            if let Ok(map) = rx.recv().await {
                let _ = this.update(cx, |view, cx| {
                    if silent {
                        view.online_bg_in_flight = false;
                    } else {
                        view.online_checking = false;
                    }
                    // Empty map means the probe timed out or failed; avoid flashing all peers
                    // offline on a single transient silent tick.
                    let should_apply = !map.is_empty() || !silent;
                    let changed = should_apply && view.online_map != map;
                    if changed {
                        view.online_map = map;
                    }
                    if changed || !silent {
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn run_server_diag(&mut self, cx: &mut Context<Self>) {
        self.diag_running = true;
        self.notify_info("正在测试服务器连通性...", cx);
        let mut probe_settings = self.settings.clone();
        probe_settings.server_addr = self.server_addr_input.read(cx).value().trim().to_owned();
        probe_settings.relay_addr = self.relay_addr_input.read(cx).value().trim().to_owned();
        probe_settings.server_key = self.server_key_input.read(cx).value().trim().to_owned();

        let tokio = self.tokio.clone();
        let (tx, rx) = async_channel::bounded(1);
        tokio.spawn(async move {
            let res = run_server_diagnostics(&probe_settings).await;
            let _ = tx.send(res).await;
        });
        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv().await {
                let _ = this.update(cx, |view, cx| {
                    view.diag_running = false;
                    match res {
                        Ok(s) => {
                            log_info("network", &s);
                            view.notify_success(s, cx);
                        }
                        Err(err) => {
                            let msg = format!("连通性测试失败: {err}");
                            log_warn("network", &msg);
                            view.notify_error(msg, cx);
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    pub(super) fn open_auth_modal(
        &mut self,
        profile: ConnectionProfile,
        file_only: bool,
        error_hint: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.auth_modal_pw_input
            .update(cx, |inp, cx| inp.set_value("", cx));
        self.auth_modal = Some(AuthModalState {
            profile,
            file_only,
            error_hint,
        });
        cx.notify();
    }

    pub(super) fn submit_auth_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.auth_modal.clone() else {
            return;
        };
        let pw = self.auth_modal_pw_input.read(cx).value().trim().to_owned();
        if pw.is_empty() {
            if let Some(m) = self.auth_modal.as_mut() {
                m.error_hint = Some("请输入访问密码".into());
            }
            cx.notify();
            return;
        }
        let mut prof = state.profile;
        prof.password = pw;
        self.pending_save_profile = Some((prof.clone(), self.auth_modal_remember_checked));
        self.auth_modal = None;
        if state.file_only {
            self.nav = NavPage::Files;
            self.start_file_channel(ConnectTarget::Profile(prof), cx);
        } else {
            self.start_viewer(ConnectTarget::Profile(prof), window, cx);
        }
    }

    pub(super) fn start_viewer(
        &mut self,
        target: ConnectTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let ConnectTarget::Profile(ref prof) = target {
            if prof.password.trim().is_empty() {
                self.open_auth_modal(prof.clone(), false, None, cx);
                return;
            }
        }
        let enter_viewer_now = matches!(target, ConnectTarget::LocalLoopback);
        self.stop_viewer(window);
        if let Ok(mut guard) = self.mailbox.lock() {
            guard.latest_frame = None;
            guard.notices.clear();
        }
        self.last_target = Some(target.clone());
        self.viewer_disconnected = false;
        self.control_center_open = false;
        self.term_open = false;
        self.term_output.clear();
        self.active_forwards.clear();
        self.screen = if enter_viewer_now {
            ScreenMode::Viewer
        } else {
            ScreenMode::Shell
        };
        if !enter_viewer_now {
            if let ConnectTarget::Profile(ref p) = target {
                self.notify_info(format!("正在连接并验证「{}」...", p.name), cx);
            }
        }
        self.streams.clear();
        self.active_stream_index = 0;
        self.can_input = false;
        self.input_muted = false;
        self.grab_requested = false;
        self.sync_grab_hardware();
        self.pan_x_frac = 0.5;
        self.pan_y_frac = 0.5;
        self.stage_toast = None;
        self.mod_state = ModifierState::default();
        self.peer_fp_short.clear();
        self.peer_label = match &target {
            ConnectTarget::LocalLoopback => "本机回环预览".into(),
            ConnectTarget::Profile(p) => p.name.clone(),
        };
        self.peer_os_kind = match &target {
            ConnectTarget::LocalLoopback => crate::os_icon::OsKind::current(),
            ConnectTarget::Profile(p) => crate::os_icon::OsKind::detect(
                &p.os_kind,
                &p.name,
                &p.peer_id,
                &self.settings.device_id,
            ),
        };
        self.viewer_banner = match &target {
            ConnectTarget::LocalLoopback => "正在准备本机回环预览...".into(),
            ConnectTarget::Profile(p) => format!("正在连接 {}...", p.name),
        };
        self.media_mode = if self.quality_preset == QualityPreset::Exact4K {
            MediaMode::Exact
        } else {
            MediaMode::Auto
        };
        self.frame_times.clear();
        self.fps = 0.0;
        self.last_e2e_ms = 0;
        self.last_decode_ms = 0;
        self.last_wire_bytes = 0;
        self.last_codec = None;

        let handle = start_session(
            &self.tokio,
            target,
            self.settings.to_policy_toggles(),
            self.settings.device_id.clone(),
            self.settings.auto_lan_direct,
            self.mailbox.clone(),
            self.wake_tx.clone(),
        );
        self.session = Some(handle);
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub(super) fn stop_viewer(&mut self, window: &mut Window) {
        if let Some(session) = self.session.take() {
            if self.can_input {
                session.clear_pointer();
                session.send(EngineCommand::ReleaseAllInput);
            }
            session.stop();
        }
        self.mod_state = ModifierState::default();
        self.grab_requested = false;
        self.stage_hovered = false;
        self.sync_grab_hardware();
        self.viewer_disconnected = false;
        self.control_center_open = false;
        self.term_open = false;
        self.term_output.clear();
        self.active_forwards.clear();
        if window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        if let Some(old) = self.current_frame.take() {
            let _ = window.drop_image(old.image);
        }
        if let Ok(mut guard) = self.mailbox.lock() {
            if let Some(pending) = guard.latest_frame.take() {
                let _ = window.drop_image(pending.image);
            }
            guard.notices.clear();
        }
        self.screen = ScreenMode::Shell;
    }

    pub(super) fn start_file_channel(&mut self, target: ConnectTarget, cx: &mut Context<Self>) {
        self.stop_file_channel();
        if let Ok(mut guard) = self.file_mailbox.lock() {
            guard.notices.clear();
        }
        self.refresh_local_files();
        self.remote_files.clear();
        self.remote_rel_path.clear();
        self.notify_info("正在连接文件通道...", cx);
        let handle = start_file_only_session(
            &self.tokio,
            target,
            self.settings.to_policy_toggles(),
            self.settings.device_id.clone(),
            self.settings.auto_lan_direct,
            self.file_mailbox.clone(),
            self.wake_tx.clone(),
        );
        self.file_session = Some(handle);
        cx.notify();
    }

    pub(super) fn stop_file_channel(&mut self) {
        if let Some(s) = self.file_session.take() {
            s.stop();
        }
        self.remote_files.clear();
    }

    pub(super) fn toggle_remote_terminal(&mut self, cx: &mut Context<Self>) {
        if self.term_open {
            if let Some(s) = &self.session {
                s.send(EngineCommand::TerminalClose { session_id: 1 });
            }
            self.term_open = false;
            cx.notify();
            return;
        }
        if let Some(s) = &self.session {
            self.term_open = true;
            s.send(EngineCommand::TerminalOpen {
                session_id: 1,
                cols: 120,
                rows: 30,
            });
            self.show_stage_toast(false, "正在开启零 SSH 加密终端...", cx);
        }
        cx.notify();
    }

    pub(super) fn send_terminal_command(&mut self, cx: &mut Context<Self>) {
        let cmd = self.term_cmd_input.read(cx).value().trim().to_owned();
        if cmd.is_empty() {
            return;
        }
        if let Some(s) = &self.session {
            let mut line = cmd.clone();
            line.push('\n');
            self.term_output.push_str(&format!("$ {cmd}\n"));
            s.send(EngineCommand::TerminalInput {
                session_id: 1,
                data: line.into_bytes(),
            });
            self.term_cmd_input
                .update(cx, |inp, cx| inp.set_value(String::new(), cx));
        }
        cx.notify();
    }

    pub(super) fn start_port_forward_from_inputs(&mut self, cx: &mut Context<Self>) {
        let lp_str = self.pf_local_input.read(cx).value().trim().to_owned();
        let rp_str = self.pf_remote_input.read(cx).value().trim().to_owned();
        let Ok(local_port) = lp_str.parse::<u16>() else {
            self.show_stage_toast(true, "请输入有效的本地端口号 (1-65535)", cx);
            return;
        };
        let Ok(remote_port) = rp_str.parse::<u16>() else {
            self.show_stage_toast(true, "请输入有效的远端端口号 (1-65535)", cx);
            return;
        };
        if local_port == 0 || remote_port == 0 {
            self.show_stage_toast(true, "端口号必须大于 0", cx);
            return;
        }
        if let Some(s) = &self.session {
            s.send(EngineCommand::StartPortForward {
                local_port,
                remote_host: "127.0.0.1".into(),
                remote_port,
            });
            if !self.active_forwards.iter().any(|(l, _)| *l == local_port) {
                self.active_forwards.push((local_port, remote_port));
            }
            self.pf_local_input
                .update(cx, |inp, cx| inp.set_value(String::new(), cx));
            self.pf_remote_input
                .update(cx, |inp, cx| inp.set_value(String::new(), cx));
        }
        cx.notify();
    }

    pub(super) fn stop_port_forward_rule(&mut self, local_port: u16, cx: &mut Context<Self>) {
        if let Some(s) = &self.session {
            s.send(EngineCommand::StopPortForward { local_port });
        }
        self.active_forwards.retain(|(l, _)| *l != local_port);
        cx.notify();
    }

    pub(super) fn input_active(&self) -> bool {
        self.can_input && !self.input_muted && !self.control_center_open
    }

    pub(super) fn release_remote_input(&mut self) {
        self.mod_state = ModifierState::default();
        if self.can_input {
            if let Some(s) = &self.session {
                s.clear_pointer();
                s.send(EngineCommand::ReleaseAllInput);
            }
        }
    }

    pub(super) fn sync_grab_hardware(&self) {
        let in_controllable_viewer = matches!(self.screen, ScreenMode::Viewer)
            && self.can_input
            && self.grab_requested
            && !self.input_muted;
        let confine_active =
            in_controllable_viewer && !self.control_center_open && self.pointer_confine_wanted;
        let hide_local_cursor = matches!(self.screen, ScreenMode::Viewer)
            && self.can_input
            && !self.input_muted
            && !self.control_center_open
            && self.stage_hovered;
        if let Some(g) = &self.grabber {
            g.set_shortcuts_inhibit(in_controllable_viewer);
            g.set_pointer_confine(confine_active);
            g.set_cursor_hidden(hide_local_cursor);
        }
    }

    pub(super) fn enable_grab(&mut self, cx: &mut Context<Self>) {
        if !self.can_input {
            self.show_stage_toast(true, "当前会话未开放键鼠控制权限", cx);
            return;
        }
        if !self.grab_caps.shortcuts_inhibit_supported
            && !self.grab_caps.pointer_constraints_supported
        {
            self.show_stage_toast(true, "当前桌面环境不支持快捷键独占", cx);
            return;
        }
        self.control_center_open = false;
        self.input_muted = false;
        self.grab_requested = true;
        self.sync_grab_hardware();
        log_trace("grab", "用户请求开启键鼠独占");
        if self.shortcuts_inhibited {
            self.show_stage_toast(false, "已开启键鼠独占（单按右 Ctrl 释放）", cx);
        } else {
            self.show_stage_toast(false, "已请求键鼠独占（单按右 Ctrl 随时释放）", cx);
        }
    }

    pub(super) fn release_grab_to_local(&mut self, message: &str, cx: &mut Context<Self>) {
        self.grab_requested = false;
        self.sync_grab_hardware();
        self.release_remote_input();
        log_trace("grab", message);
        self.show_stage_toast(false, message, cx);
    }

    pub(super) fn set_control_center_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.control_center_open = open;
        if open {
            self.release_remote_input();
        }
        self.sync_grab_hardware();
        cx.notify();
    }

    fn handle_grab_event(&mut self, ev: GrabEvent, cx: &mut Context<Self>) {
        match ev {
            GrabEvent::Ready(caps) => {
                log_trace("grab", &format!("Native input grab caps: {caps:?}"));
                self.grab_caps = caps;
                cx.notify();
            }
            GrabEvent::ShortcutsInhibitChanged(active) => {
                let changed = self.shortcuts_inhibited != active;
                self.shortcuts_inhibited = active;
                log_trace("grab", &format!("shortcuts_inhibited={active}"));
                if changed && matches!(self.screen, ScreenMode::Viewer) && self.grab_requested {
                    if active {
                        self.show_stage_toast(
                            false,
                            "键鼠独占已激活（全部组合键直传 · 单按右 Ctrl 释放）",
                            cx,
                        );
                    } else {
                        self.show_stage_toast(true, "桌面已停止快捷键独占", cx);
                    }
                } else {
                    cx.notify();
                }
            }
            GrabEvent::PointerConfineChanged(active) => {
                self.pointer_confined = active;
                log_trace("grab", &format!("pointer_confined={active}"));
                cx.notify();
            }
            GrabEvent::ForwardedKey { keysym, down } => {
                if self.input_active() {
                    if let Some(session) = &self.session {
                        session.send(EngineCommand::KeySym { keysym, down });
                    }
                }
            }
            GrabEvent::RightCtrlPressed {
                released_active_grab,
            } => {
                if !matches!(self.screen, ScreenMode::Viewer)
                    || !self.can_input
                    || self.control_center_open
                {
                    return;
                }
                if released_active_grab
                    || self.grab_requested
                    || self.shortcuts_inhibited
                    || self.pointer_confined
                {
                    self.release_grab_to_local(
                        "已释放键鼠到本机（再次单按右 Ctrl 可重新独占）",
                        cx,
                    );
                } else {
                    self.enable_grab(cx);
                }
            }
        }
    }

    pub(super) fn show_stage_toast(
        &mut self,
        is_error: bool,
        msg: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        let expires = Instant::now() + Duration::from_millis(3500);
        self.stage_toast = Some((is_error, msg.into(), expires));
        let tokio = self.tokio.clone();
        let (tx, rx) = async_channel::bounded::<()>(1);
        tokio.spawn(async move {
            tokio::time::sleep(Duration::from_millis(3600)).await;
            let _ = tx.send(()).await;
        });
        cx.spawn(async move |this, cx| {
            if rx.recv().await.is_ok() {
                let _ = this.update(cx, |view, cx| {
                    if view
                        .stage_toast
                        .as_ref()
                        .is_some_and(|(_, _, exp)| Instant::now() >= *exp)
                    {
                        view.stage_toast = None;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        cx.notify();
    }

    pub(super) fn active_stage_toast(&self) -> Option<(bool, &str)> {
        self.stage_toast
            .as_ref()
            .filter(|(_, _, exp)| Instant::now() < *exp)
            .map(|(is_err, txt, _)| (*is_err, txt.as_str()))
    }

    pub(super) fn apply_quality_preset(&mut self, preset: QualityPreset, cx: &mut Context<Self>) {
        self.quality_preset = preset;
        match preset {
            QualityPreset::Fast720 | QualityPreset::Balanced900 | QualityPreset::Sharp1080 => {
                self.last_h264_preset = preset;
                if self.media_mode == MediaMode::Exact {
                    self.media_mode = MediaMode::Auto;
                }
                if let Some(s) = &self.session {
                    s.send(EngineCommand::SetMediaMode(self.media_mode));
                    if let Some(edge) = preset.max_edge() {
                        s.send(EngineCommand::SetMaxEdge(edge));
                    }
                }
            }
            QualityPreset::Exact4K => {
                self.media_mode = MediaMode::Exact;
                if let Some(s) = &self.session {
                    s.send(EngineCommand::SetMediaMode(MediaMode::Exact));
                }
            }
        }
        log_trace("viewer", &format!("画质切换: {}", preset.label()));
        self.show_stage_toast(false, format!("画质已切换为 {}", preset.label()), cx);
    }

    pub(super) fn apply_media_mode(&mut self, mode: MediaMode, cx: &mut Context<Self>) {
        self.media_mode = mode;
        match mode {
            MediaMode::Exact => {
                self.quality_preset = QualityPreset::Exact4K;
                if let Some(s) = &self.session {
                    s.send(EngineCommand::SetMediaMode(MediaMode::Exact));
                }
            }
            MediaMode::Auto | MediaMode::Motion => {
                if self.quality_preset == QualityPreset::Exact4K {
                    self.quality_preset = self.last_h264_preset;
                }
                if let Some(s) = &self.session {
                    s.send(EngineCommand::SetMediaMode(mode));
                    if let Some(edge) = self.quality_preset.max_edge() {
                        s.send(EngineCommand::SetMaxEdge(edge));
                    }
                }
            }
        }
        let mode_label = match mode {
            MediaMode::Auto => "智能清晰",
            MediaMode::Motion => "极速流畅",
            MediaMode::Exact => "4K 无损",
        };
        log_trace("viewer", &format!("传输模式切换: {mode_label}"));
        self.show_stage_toast(false, format!("传输模式：{mode_label}"), cx);
    }

    fn record_connected_device(&mut self, peer_fp: &str, cx: &mut Context<Self>) {
        if let Some((mut prof, remember_pw)) = self.pending_save_profile.take() {
            if !peer_fp.is_empty() {
                prof.peer_fp = peer_fp.to_owned();
            }
            if !remember_pw {
                prof.password.clear();
            }
            prof.last_connected_ms = now_epoch_ms();
            if save_device_profile(prof).is_ok() {
                self.refresh_status(cx);
            }
        }
    }

    fn drain_mailbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (notices, frame) = match self.mailbox.lock() {
            Ok(mut guard) => (std::mem::take(&mut guard.notices), guard.latest_frame.take()),
            Err(_) => (Vec::new(), None),
        };

        for n in notices {
            match n {
                SessionNotice::Connecting(msg) => {
                    self.viewer_banner = msg;
                    self.viewer_disconnected = false;
                }
                SessionNotice::Ready {
                    peer_fp,
                    route_label,
                    streams,
                    active_stream_index,
                    can_input,
                } => {
                    if let Some(inferred) = streams
                        .first()
                        .and_then(|s| crate::os_icon::OsKind::from_stream_mapping(&s.mapping_id))
                    {
                        self.peer_os_kind = inferred;
                        if let Some((ref mut prof, _)) = self.pending_save_profile {
                            prof.os_kind = inferred.as_str().to_owned();
                        }
                    }
                    self.record_connected_device(&peer_fp, cx);
                    self.auth_modal = None;
                    self.screen = ScreenMode::Viewer;
                    self.focus_handle.focus(window, cx);
                    self.peer_fp_short = format!(
                        "{} · {}",
                        peer_fp.chars().take(8).collect::<String>(),
                        route_label
                    );
                    self.streams = streams;
                    self.active_stream_index = active_stream_index;
                    self.can_input = can_input;
                    self.viewer_disconnected = false;
                    self.viewer_banner = "等待画面...".into();
                    if let Some(s) = &self.session {
                        match self.quality_preset {
                            QualityPreset::Fast720 => {
                                s.send(EngineCommand::SetMediaMode(MediaMode::Auto));
                                s.send(EngineCommand::SetMaxEdge(1280));
                            }
                            QualityPreset::Balanced900 => {
                                s.send(EngineCommand::SetMediaMode(MediaMode::Auto));
                                s.send(EngineCommand::SetMaxEdge(1600));
                            }
                            QualityPreset::Sharp1080 => {
                                s.send(EngineCommand::SetMediaMode(MediaMode::Auto));
                                s.send(EngineCommand::SetMaxEdge(1920));
                            }
                            QualityPreset::Exact4K => {
                                s.send(EngineCommand::SetMediaMode(MediaMode::Exact));
                            }
                        }
                    }
                }
                SessionNotice::RemoteClipboard(text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    let msg = format!("已拉取远端剪贴板（{} 字节）", text.len());
                    self.show_stage_toast(false, msg, cx);
                }
                SessionNotice::RemoteClipboardFileOffer { offer_id, summary } => {
                    if let Some(s) = &self.session {
                        s.send(EngineCommand::PullRemoteClipboardOffer(offer_id));
                    }
                    self.show_stage_toast(
                        false,
                        format!("远端复制了大文件 {summary}，正在高速压缩拉取..."),
                        cx,
                    );
                }
                SessionNotice::FileTransferStatus { ok, message } => {
                    self.show_stage_toast(!ok, message, cx);
                }
                SessionNotice::HostActionResult { ok, message } => {
                    if ok && message.contains("隐私模式已开启") {
                        self.remote_privacy_active = true;
                    } else if ok && message.contains("隐私模式已关闭") {
                        self.remote_privacy_active = false;
                    }
                    self.show_stage_toast(!ok, message, cx);
                }
                SessionNotice::TerminalOutput { text } => {
                    self.term_output.push_str(&text);
                    if self.term_output.len() > 16 * 1024 {
                        let cut = self.term_output.len() - 12 * 1024;
                        let mut idx = cut;
                        while idx < self.term_output.len() && !self.term_output.is_char_boundary(idx)
                        {
                            idx += 1;
                        }
                        self.term_output.drain(..idx);
                    }
                }
                SessionNotice::TerminalClosed { reason } => {
                    self.term_open = false;
                    self.term_output.push_str(&format!("\n[{reason}]\n"));
                    self.show_stage_toast(false, reason, cx);
                }
                SessionNotice::PortForwardStatus { ok, message } => {
                    self.show_stage_toast(!ok, message, cx);
                }
                SessionNotice::RemoteFileList { .. }
                | SessionNotice::FileTransferProgress { .. } => {}
                SessionNotice::Disconnected(reason) => {
                    self.pending_save_profile = None;
                    self.grab_requested = false;
                    self.sync_grab_hardware();
                    log_warn("session", &format!("会话断开: {reason}"));
                    let friendly = if reason.contains("peer did not respond in time")
                        || reason.contains("peer offline")
                    {
                        "对方未在线或未开启允许连接".to_owned()
                    } else {
                        format!("连接已断开：{reason}")
                    };
                    if self.screen == ScreenMode::Shell {
                        let is_auth_err = reason.contains("验证失败") || reason.contains("密码");
                        if is_auth_err {
                            if let Some(ConnectTarget::Profile(mut prof)) = self.last_target.clone()
                            {
                                prof.password.clear();
                                self.open_auth_modal(prof, false, Some(reason.clone()), cx);
                            } else {
                                self.notify_error(friendly, cx);
                            }
                        } else {
                            self.notify_error(friendly, cx);
                        }
                    } else {
                        self.viewer_disconnected = true;
                        self.viewer_banner = friendly;
                    }
                }
                SessionNotice::Error(err) => {
                    self.pending_save_profile = None;
                    self.grab_requested = false;
                    self.sync_grab_hardware();
                    log_error("session", &err);
                    if self.screen == ScreenMode::Shell {
                        self.notify_error(err, cx);
                    } else {
                        self.viewer_disconnected = true;
                        self.viewer_banner = err;
                    }
                }
            }
        }

        let file_notices = match self.file_mailbox.lock() {
            Ok(mut guard) => std::mem::take(&mut guard.notices),
            Err(_) => Vec::new(),
        };
        for n in file_notices {
            match n {
                SessionNotice::Ready { peer_fp, .. } => {
                    self.record_connected_device(&peer_fp, cx);
                    self.notify_success("加密文件通道已连接", cx);
                    if let Some(s) = &self.file_session {
                        s.send(EngineCommand::ListRemoteFiles(self.remote_rel_path.clone()));
                    }
                }
                SessionNotice::RemoteFileList {
                    rel_path,
                    entries,
                    error,
                } => {
                    self.remote_rel_path = rel_path;
                    self.remote_files = entries;
                    if let Some(err) = error {
                        self.notify_error(format!("读取远端目录失败: {err}"), cx);
                    }
                }
                SessionNotice::FileTransferProgress {
                    file_name,
                    is_upload,
                    transferred_bytes,
                    total_bytes,
                    bytes_per_sec,
                } => {
                    self.file_transfer_progress = Some(FileTransferProgressState {
                        file_name,
                        is_upload,
                        transferred_bytes,
                        total_bytes,
                        bytes_per_sec,
                    });
                }
                SessionNotice::FileTransferStatus { ok, message } => {
                    self.file_transfer_progress = None;
                    if ok {
                        self.notify_success(message, cx);
                        self.refresh_local_files();
                        if let Some(s) = &self.file_session {
                            s.send(EngineCommand::ListRemoteFiles(self.remote_rel_path.clone()));
                        }
                    } else {
                        self.notify_error(message, cx);
                    }
                }
                SessionNotice::Disconnected(reason) | SessionNotice::Error(reason) => {
                    self.file_transfer_progress = None;
                    self.pending_save_profile = None;
                    self.notify_error(format!("文件通道断开: {reason}"), cx);
                    self.file_session = None;
                }
                _ => {}
            }
        }

        if let Some(new_frame) = frame {
            if let Some(old) = self.current_frame.take() {
                let _ = window.drop_image(old.image);
            }
            let now_ms = now_epoch_ms();
            // Measure local decode+present latency (avoids bogus cross-machine NTP clock skew).
            let e2e_ms = now_ms
                .saturating_sub(new_frame.decoded_at_ms)
                .saturating_add(u64::from(new_frame.decode_ms));

            let now_inst = Instant::now();
            self.frame_times.push_back(now_inst);
            while let Some(front) = self.frame_times.front() {
                if now_inst.duration_since(*front) > Duration::from_secs(1) {
                    self.frame_times.pop_front();
                } else {
                    break;
                }
            }
            self.fps = self.frame_times.len() as f32;
            self.last_e2e_ms = e2e_ms;
            self.last_decode_ms = new_frame.decode_ms;
            self.last_wire_bytes = new_frame.wire_bytes;
            self.last_codec = Some(new_frame.codec);
            self.active_stream_index = new_frame.stream_index;

            if self.timing_enabled {
                eprintln!(
                    "[zr-gpui] {} {}x{} (orig {}x{}) e2e={}ms dec={}ms wire={:.1}KB fps={:.1}",
                    new_frame.codec.label(),
                    new_frame.coded_width,
                    new_frame.coded_height,
                    new_frame.orig_width,
                    new_frame.orig_height,
                    e2e_ms,
                    new_frame.decode_ms,
                    (new_frame.wire_bytes as f64) / 1024.0,
                    self.fps,
                );
            }
            self.current_frame = Some(new_frame);
        }
    }

    pub(super) fn current_stream(&self) -> Option<&StreamDescriptor> {
        self.streams
            .iter()
            .find(|s| s.index == self.active_stream_index)
            .or_else(|| self.streams.first())
    }

    pub(super) fn send_pointer_from_window(&mut self, pos: gpui::Point<Pixels>) {
        if !self.input_active() {
            return;
        }
        let Some(stream) = self.current_stream() else {
            return;
        };
        let bounds = self.canvas_bounds.get();
        let (src_w, src_h) = self
            .current_frame
            .as_ref()
            .map_or((stream.width, stream.height), |f| {
                (f.orig_width, f.orig_height)
            });
        let canvas = RectF {
            x: f32::from(bounds.origin.x),
            y: f32::from(bounds.origin.y),
            w: f32::from(bounds.size.width),
            h: f32::from(bounds.size.height),
        };
        if let Some((rx, ry)) = map_pointer_in_viewport(
            (f32::from(pos.x), f32::from(pos.y)),
            canvas,
            (src_w, src_h),
            self.fit_mode,
            (self.pan_x_frac, self.pan_y_frac),
        ) {
            if let Some(session) = &self.session {
                session.send(EngineCommand::PointerAbs {
                    node_id: stream.node_id,
                    x: rx,
                    y: ry,
                });
            }
        }
    }

    fn render_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        render_messages(cx);
        render_image_preview(window, cx);
        let is_fullscreen = window.is_fullscreen();

        let body = match self.nav {
            NavPage::Remote => self.render_home(cx).into_any_element(),
            NavPage::Devices => self.render_devices(cx).into_any_element(),
            NavPage::Files => self.render_files(cx).into_any_element(),
            NavPage::Settings => self.render_settings(cx).into_any_element(),
        };

        let mut shell = Shell::new(body)
            .id("zireael-shell")
            .sidebar(self.render_sidebar(cx))
            .footer(self.render_status_bar(cx))
            .footer_height(px(28.0))
            .main_padding_units(24.0)
            .main_scroll();

        if is_fullscreen {
            let theme = cx.global::<Config>().theme.clone();
            shell = shell.overlay(widgets::zr_button(
                "hdr-exit-fs",
                &theme,
                widgets::BtnKind::WarningSoft,
                widgets::BtnSize::Compact,
                Some(IconName::Minimize2),
                "退出全屏 (F11)",
                cx.listener(|_this, _ev, window, cx| {
                    window.toggle_fullscreen();
                    cx.notify();
                }),
            ));
        }

        // Apply resolved static UI font on the shell root because Liora's Shell
        // does not propagate Config.fonts.ui_families to Button/Tag/Checkbox/Segmented/Sidebar.
        // PortalLayer must sit directly on the full-viewport root (NOT inside Shell::overlay,
        // which shrink-wraps overlays at top-right and collapses PortalLayer's bounds to 0x0).
        let auth_modal_el = self.auth_modal.as_ref().map(|m| {
            let theme = cx.global::<Config>().theme.clone();
            let title = format!("输入「{}」的访问密码", m.profile.name);
            let sub = format!("目标识别码：{}", format_device_id(&m.profile.peer_id));
            let err_hint = m.error_hint.clone();
            gpui::div()
                .id("auth-modal-backdrop")
                .absolute()
                .inset_0()
                .bg(gpui::rgba(0x00000088))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(gpui::MouseButton::Left, |_ev, _w, cx| cx.stop_propagation())
                .child(
                    widgets::bento_card(&theme)
                        .w(px(400.0))
                        .gap(px(14.0))
                        .shadow_lg()
                        .child(
                            gpui::div()
                                .flex()
                                .flex_col()
                                .gap(px(3.0))
                                .child(
                                    gpui::div()
                                        .text_base()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.neutral.text_1)
                                        .child(title),
                                )
                                .child(
                                    gpui::div()
                                        .text_xs()
                                        .text_color(theme.neutral.text_3)
                                        .child(sub),
                                ),
                        )
                        .when_some(err_hint, |card, hint| {
                            card.child(
                                gpui::div()
                                    .px(px(10.0))
                                    .py(px(6.0))
                                    .rounded(px(6.0))
                                    .bg(theme.danger.light_9)
                                    .text_xs()
                                    .text_color(theme.danger.base)
                                    .child(hint),
                            )
                        })
                        .child(self.auth_modal_pw_input.clone())
                        .child(self.auth_modal_remember.clone())
                        .child(
                            gpui::div()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap(px(8.0))
                                .child(widgets::zr_button(
                                    "auth-modal-cancel",
                                    &theme,
                                    widgets::BtnKind::Secondary,
                                    widgets::BtnSize::Compact,
                                    None,
                                    "取消",
                                    cx.listener(|this, _ev, _w, cx| {
                                        this.auth_modal = None;
                                        cx.notify();
                                    }),
                                ))
                                .child(widgets::zr_button(
                                    "auth-modal-submit",
                                    &theme,
                                    widgets::BtnKind::Primary,
                                    widgets::BtnSize::Compact,
                                    Some(IconName::ArrowRight),
                                    "立即连接",
                                    cx.listener(|this, _ev, window, cx| {
                                        this.submit_auth_modal(window, cx);
                                    }),
                                )),
                        ),
                )
        });

        gpui::div()
            .relative()
            .size_full()
            .when_some(self.ui_font.clone(), |el, font| el.font_family(font))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" && this.auth_modal.is_some() {
                    this.auth_modal = None;
                    cx.notify();
                    return;
                }
                if ev.keystroke.key == "f11" {
                    window.toggle_fullscreen();
                    cx.notify();
                }
            }))
            .child(shell)
            .when_some(auth_modal_el, |root, modal| root.child(modal))
            .child(PortalLayer)
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Config>().theme.clone();
        let host_running = self.is_host_running();
        let paused = self.status.as_ref().is_some_and(|s| s.global_paused);
        let devices = self
            .status
            .as_ref()
            .map_or_else(Vec::new, |s| s.devices.clone());
        let total_devs = devices.len();
        let online_devs = devices
            .iter()
            .filter(|d| d.is_direct() || self.device_online_state(&d.peer_id) == Some(true))
            .count();

        let (host_label, host_fg) = if paused {
            ("已暂停接入", theme.warning.base)
        } else if host_running {
            ("被控就绪", theme.success.base)
        } else {
            ("未开启被控", theme.neutral.text_2)
        };
        let host_detail = if self.settings.has_relay_server() {
            format!("· {}", self.settings.server_addr)
        } else {
            "· 未配置服务器".to_owned()
        };
        let host_hover = theme.neutral.hover;
        let host_item = StatusBarItem::custom(
            gpui::div()
                .id("sb-host")
                .flex()
                .items_center()
                .gap(px(5.0))
                .h(px(22.0))
                .px(px(6.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .hover(move |s| s.bg(host_hover))
                .on_click(cx.listener(|this, _ev, _w, cx| {
                    this.toggle_host_service(cx);
                }))
                .child(widgets::status_dot(host_fg, 6.0))
                .child(
                    gpui::div()
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(host_fg)
                        .child(host_label),
                )
                .child(
                    gpui::div()
                        .text_size(px(12.0))
                        .text_color(theme.neutral.text_3)
                        .child(host_detail),
                ),
        );

        let lan_count = self.lan_peers.len();
        let net_label = if self.online_checking || self.lan_scanning {
            "检测在线状态...".to_owned()
        } else if self.settings.has_relay_server() {
            if lan_count > 0 {
                format!("远端在线 {online_devs}/{total_devs} · 局域网 {lan_count}")
            } else {
                format!("远端在线 {online_devs}/{total_devs}")
            }
        } else if lan_count > 0 {
            format!("局域网发现 {lan_count} 台")
        } else {
            "未配置服务器".to_owned()
        };
        let net_loading = self.online_checking || self.lan_scanning;
        let net_item = sb_action_item_loading(
            "sb-net",
            &theme,
            Some(IconName::Globe),
            net_label,
            net_loading,
            cx.listener(|this, _ev, _w, cx| {
                this.refresh_online_status(cx);
                this.refresh_lan_discovery(cx);
            }),
        );

        let my_id_raw = self.settings.device_id.clone();
        let my_id_fmt = format_device_id(&my_id_raw);
        let id_item = sb_action_item(
            "sb-id",
            &theme,
            Some(IconName::Copy),
            my_id_fmt,
            cx.listener(move |this, _ev, _w, cx| {
                this.copy_text("识别码", my_id_raw.clone(), cx);
            }),
        );

        let sec_label = if self.settings.privacy_mode_on_connect {
            "隐私幕布已开"
        } else if self.settings.fixed_password_enabled && self.settings.fixed_password_hash.is_some()
        {
            "固定密码已启用"
        } else {
            "仅临时密码"
        };
        let sec_item = sb_action_item(
            "sb-sec",
            &theme,
            Some(IconName::Shield),
            sec_label,
            cx.listener(|this, _ev, _w, cx| {
                this.open_settings_tab(SettingsTab::Security, cx);
            }),
        );

        let next_theme = match self.theme_mode {
            ThemeMode::System => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::System,
        };
        let theme_label = match self.theme_mode {
            ThemeMode::System => "跟随系统",
            ThemeMode::Light => "浅色",
            ThemeMode::Dark => "深色",
        };
        let theme_item = sb_action_item(
            "sb-theme",
            &theme,
            Some(match self.theme_mode {
                ThemeMode::System => IconName::Monitor,
                ThemeMode::Light => IconName::Sun,
                ThemeMode::Dark => IconName::Moon,
            }),
            theme_label,
            cx.listener(move |this, _ev, window, cx| {
                this.set_theme_mode(next_theme, window, cx);
            }),
        );

        let ver_item = sb_action_item(
            "sb-ver",
            &theme,
            None,
            format!("v{}", env!("CARGO_PKG_VERSION")),
            cx.listener(|this, _ev, _w, cx| {
                this.open_settings_tab(SettingsTab::About, cx);
            }),
        );

        StatusBar::new()
            .id("zireael-status-bar")
            .height(px(28.0))
            .borderless()
            .left_item(host_item)
            .left_item(StatusBarItem::separator())
            .left_item(net_item)
            .right_item(id_item)
            .right_item(StatusBarItem::separator())
            .right_item(sec_item)
            .right_item(StatusBarItem::separator())
            .right_item(theme_item)
            .right_item(StatusBarItem::separator())
            .right_item(ver_item)
    }
}

impl Render for ZireaelApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drain_mailbox(window, cx);
        match self.screen {
            ScreenMode::Shell => self.render_shell(window, cx).into_any_element(),
            ScreenMode::Viewer => self.render_viewer(cx).into_any_element(),
        }
    }
}

fn sb_action_item(
    id: &'static str,
    theme: &liora_theme::Theme,
    icon: Option<IconName>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> StatusBarItem {
    sb_action_item_loading(id, theme, icon, label, false, on_click)
}

fn sb_action_item_loading(
    id: &'static str,
    theme: &liora_theme::Theme,
    icon: Option<IconName>,
    label: impl Into<SharedString>,
    loading: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> StatusBarItem {
    let hover_bg = theme.neutral.hover;
    let fg = theme.neutral.text_2;
    StatusBarItem::custom(
        gpui::div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(5.0))
            .h(px(22.0))
            .px(px(6.0))
            .rounded(px(4.0))
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(on_click)
            .when(loading, |row| {
                row.child(liora_components::spin_icon(
                    gpui::ElementId::Name(format!("{id}-spin").into()),
                    liora_icons::Icon::new(IconName::RefreshCw)
                        .size_units(12.0)
                        .color(fg),
                ))
            })
            .when(!loading, |row| {
                row.when_some(icon, |row, ic| {
                    row.child(liora_icons::Icon::new(ic).size_units(12.0).color(fg))
                })
            })
            .child(
                gpui::div()
                    .text_size(px(12.0))
                    .text_color(fg)
                    .child(label.into()),
            ),
    )
}

fn ordered_saved_wallpapers(settings: &AppSettings) -> Vec<PathBuf> {
    let mut disk = crate::storage::list_saved_wallpapers();
    let mut out = Vec::with_capacity(disk.len());
    for recent in &settings.privacy_recent_wallpapers {
        if let Some(pos) = disk
            .iter()
            .position(|p| p.to_string_lossy() == recent.as_str())
        {
            out.push(disk.remove(pos));
        }
    }
    out.extend(disk);
    out
}

fn theme_mode_key(mode: ThemeMode) -> &'static str {
    match mode {
        ThemeMode::Light => "light",
        ThemeMode::Dark => "dark",
        ThemeMode::System => "system",
    }
}

fn make_switch(
    id: &'static str,
    checked: bool,
    weak: gpui::WeakEntity<ZireaelApp>,
    on_toggle: impl Fn(&mut ZireaelApp, bool, &mut Context<ZireaelApp>) + 'static,
    cx: &mut Context<ZireaelApp>,
) -> Entity<Switch> {
    cx.new(|cx| {
        Switch::new(checked, cx)
            .id(id)
            .on_change(move |checked, _w, cx| {
                let _ = weak.update(cx, |this, cx| on_toggle(this, checked, cx));
            })
    })
}
