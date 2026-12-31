use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{
    AnyWindowHandle, App, Bounds, Global, QuitMode, TitlebarOptions, Window, WindowBounds,
    WindowOptions, prelude::*, px, size,
};
use liora_core::{Config, attach_system_theme_observer};
use liora_tray::{
    MenuEvent, MouseButton, MouseButtonState, Tray, TrayCommand, TrayConfig, TrayIconEvent,
    TrayIconImage, TrayMenuItemSpec, icon_from_rgba, pump_platform_events,
};
use tokio::runtime::Handle as TokioHandle;

use crate::diagnostics::{log_error, log_info, log_warn};
use crate::engine::{HostAuthState, HostServiceEvent, LanHostHandle, start_lan_host};
use crate::storage::AppSettings;
use crate::transfer::HostPolicyToggles;
use crate::ui::ZireaelApp;

/// Shared background host runtime that outlives main-window hide/reopen in tray-resident mode.
pub struct HostRuntimeGlobal {
    pub lan_host: Arc<Mutex<Option<LanHostHandle>>>,
    pub host_auth: Arc<Mutex<HostAuthState>>,
    pub host_toggles: Arc<Mutex<HostPolicyToggles>>,
    pub lan_discoverable: Arc<AtomicBool>,
    pub event_tx: async_channel::Sender<HostServiceEvent>,
    pub event_rx: async_channel::Receiver<HostServiceEvent>,
    pub last_status: Arc<Mutex<Option<String>>>,
}

impl Global for HostRuntimeGlobal {}

pub fn init_host_runtime(
    tokio: &TokioHandle,
    settings: &AppSettings,
    cx: &mut App,
) {
    if cx.has_global::<HostRuntimeGlobal>() {
        return;
    }
    let temp_pw = ciri_access::generate_temp_password();
    let host_auth = Arc::new(Mutex::new(HostAuthState::from_settings(settings, temp_pw)));
    let host_toggles = Arc::new(Mutex::new(settings.to_policy_toggles()));
    let lan_discoverable = Arc::new(AtomicBool::new(settings.lan_discoverable));
    let (event_tx, event_rx) = async_channel::bounded::<HostServiceEvent>(16);
    let lan_host = Arc::new(Mutex::new(None));
    let last_status = Arc::new(Mutex::new(None));

    if settings.auto_start_host {
        let handle = start_lan_host(
            tokio,
            settings.clone(),
            host_auth.clone(),
            host_toggles.clone(),
            lan_discoverable.clone(),
            event_tx.clone(),
        );
        if let Ok(mut guard) = lan_host.lock() {
            *guard = Some(handle);
        }
        log_info("host", "已随应用启动自动开启被控服务");
    }

    cx.set_global(HostRuntimeGlobal {
        lan_host,
        host_auth,
        host_toggles,
        lan_discoverable,
        event_tx,
        event_rx,
        last_status,
    });
}

struct ZireaelTrayState {
    tray: Tray,
    tokio: TokioHandle,
    window: Option<AnyWindowHandle>,
    resident_enabled: bool,
}

impl Global for ZireaelTrayState {}

/// Installs the native system tray icon and starts a bounded event pump loop.
pub fn init_tray(tokio: TokioHandle, resident_enabled: bool, cx: &mut App) {
    let (tx, rx) = async_channel::unbounded::<TrayCommand>();

    let menu_tx = tx.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        if let Some(cmd) = TrayCommand::from_id(event.id().0.as_str()) {
            let _ = menu_tx.try_send(cmd);
        }
    })));

    let icon_tx = tx.clone();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if matches!(
            event,
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } | TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            }
        ) {
            let _ = icon_tx.try_send(TrayCommand::Toggle);
        }
    }));

    let menu = vec![
        TrayMenuItemSpec::action("显示飞燕主窗口", TrayCommand::Show),
        TrayMenuItemSpec::action("隐藏到系统托盘", TrayCommand::Hide),
        TrayMenuItemSpec::separator(),
        TrayMenuItemSpec::check(
            "关闭窗口时常驻托盘",
            TrayCommand::Custom("resident".into()),
            resident_enabled,
        ),
        TrayMenuItemSpec::separator(),
        TrayMenuItemSpec::action("退出飞燕", TrayCommand::Quit),
    ];

    let dark_panel = cx.global::<Config>().theme.name == "dark";
    let mut cfg = TrayConfig::new("io.zireael.zireael")
        .tooltip("飞燕 · Zireael 远程桌面")
        .menu(menu);
    if let Ok(icon) = build_zireael_tray_icon(dark_panel) {
        cfg = cfg.icon(icon);
    }

    match Tray::install(cfg) {
        Ok(tray) => {
            cx.set_global(ZireaelTrayState {
                tray,
                tokio,
                window: None,
                resident_enabled,
            });
            cx.set_quit_mode(if resident_enabled {
                QuitMode::Explicit
            } else {
                QuitMode::LastWindowClosed
            });
            log_info("tray", &format!("系统托盘已初始化 (resident={resident_enabled})"));
        }
        Err(err) => {
            log_warn("tray", &format!("初始化系统托盘失败，将退回普通窗口模式: {err}"));
            return;
        }
    }

    cx.spawn(async move |cx: &mut gpui::AsyncApp| {
        loop {
            pump_platform_events();
            while let Ok(cmd) = rx.try_recv() {
                let _ = cx.update(|cx| handle_tray_command(cmd, cx));
            }
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
        }
    })
    .detach();
}

/// Synchronizes tray-resident mode from the Settings Center switch.
pub fn apply_tray_resident_mode(enabled: bool, cx: &mut App) {
    cx.set_quit_mode(if enabled {
        QuitMode::Explicit
    } else {
        QuitMode::LastWindowClosed
    });
    if cx.has_global::<ZireaelTrayState>() {
        let state = cx.global_mut::<ZireaelTrayState>();
        state.resident_enabled = enabled;
        let _ = state
            .tray
            .set_check_state(&TrayCommand::Custom("resident".into()), enabled);
    }
}

/// Opens (or activates) the primary Zireael desktop window.
pub fn open_main_window(tokio: TokioHandle, cx: &mut App) -> Option<AnyWindowHandle> {
    if cx.has_global::<ZireaelTrayState>() {
        if let Some(existing) = cx.global::<ZireaelTrayState>().window {
            if existing
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
            {
                return Some(existing);
            }
        }
    }

    let bounds = Bounds::centered(None, size(px(1320.0), px(820.0)), cx);
    let options = WindowOptions {
        app_id: Some("io.zireael.zireael".into()),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("飞燕 · Zireael".into()),
            ..Default::default()
        }),
        ..Default::default()
    };

    match cx.open_window(options, move |window, cx| {
        attach_system_theme_observer(window, cx);
        window.on_window_should_close(cx, handle_window_should_close);
        cx.new(|cx| ZireaelApp::new(tokio, window, cx))
    }) {
        Ok(handle) => {
            let any: AnyWindowHandle = handle.into();
            if cx.has_global::<ZireaelTrayState>() {
                cx.global_mut::<ZireaelTrayState>().window = Some(any);
            }
            cx.activate(true);
            Some(any)
        }
        Err(err) => {
            log_error("app", &format!("创建主窗口失败: {err}"));
            None
        }
    }
}

fn handle_window_should_close(_window: &mut Window, cx: &mut App) -> bool {
    if cx.has_global::<ZireaelTrayState>() {
        let state = cx.global_mut::<ZireaelTrayState>();
        if state.resident_enabled {
            state.window = None;
            log_info("tray", "主窗口已最小化到系统托盘后台常驻");
            return true;
        }
    }
    true
}

fn handle_tray_command(cmd: TrayCommand, cx: &mut App) {
    match cmd {
        TrayCommand::Show => {
            if cx.has_global::<ZireaelTrayState>() {
                let tokio = cx.global::<ZireaelTrayState>().tokio.clone();
                let _ = open_main_window(tokio, cx);
            }
        }
        TrayCommand::Hide => {
            if cx.has_global::<ZireaelTrayState>() {
                let handle = cx.global_mut::<ZireaelTrayState>().window.take();
                if let Some(h) = handle {
                    let _ = h.update(cx, |_, window, _| window.remove_window());
                }
            }
        }
        TrayCommand::Toggle => {
            let is_open = cx
                .has_global::<ZireaelTrayState>()
                .then(|| cx.global::<ZireaelTrayState>().window.is_some())
                .unwrap_or(false);
            if is_open {
                handle_tray_command(TrayCommand::Hide, cx);
            } else {
                handle_tray_command(TrayCommand::Show, cx);
            }
        }
        TrayCommand::Custom(name) if name == "resident" => {
            let next = cx
                .has_global::<ZireaelTrayState>()
                .then(|| !cx.global::<ZireaelTrayState>().resident_enabled)
                .unwrap_or(true);
            apply_tray_resident_mode(next, cx);
            let mut settings = crate::storage::AppSettings::load_or_init();
            settings.tray_resident = next;
            let _ = settings.save_atomic();
        }
        TrayCommand::Quit => {
            log_info("tray", "用户从系统托盘退出飞燕");
            cx.quit();
        }
        _ => {}
    }
}

/// Generates a crisp 64×64 anti-aliased borderless monochrome Zireael tray glyph in RGBA.
fn build_zireael_tray_icon(dark_panel: bool) -> liora_tray::Result<TrayIconImage> {
    const SIZE: u32 = 64;
    let rgba = crate::brand_icon::render_zireael_tray_icon_rgba(SIZE, dark_panel);
    icon_from_rgba(rgba, SIZE, SIZE)
}
