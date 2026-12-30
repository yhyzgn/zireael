use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{
    AnyWindowHandle, App, Bounds, Global, QuitMode, TitlebarOptions, Window, WindowBounds,
    WindowOptions, prelude::*, px, size,
};
use liora_core::attach_system_theme_observer;
use liora_tray::{
    MenuEvent, MouseButton, MouseButtonState, Tray, TrayCommand, TrayConfig, TrayIconEvent,
    TrayIconImage, TrayMenuItemSpec, icon_from_rgba, pump_platform_events,
};
use tokio::runtime::Handle as TokioHandle;

use crate::diagnostics::{log_error, log_info, log_warn};
use crate::engine::{HostAuthState, HostServiceEvent, LanHostHandle, start_lan_host};
use crate::storage::AppSettings;
use crate::transfer::HostPolicyToggles;
use crate::ui::StarRiftApp;

/// Shared background host runtime that outlives main-window hide/reopen in tray-resident mode.
pub struct HostRuntimeGlobal {
    pub lan_host: Arc<Mutex<Option<LanHostHandle>>>,
    pub host_auth: Arc<Mutex<HostAuthState>>,
    pub host_toggles: Arc<Mutex<HostPolicyToggles>>,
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
    let temp_pw = sr_access::generate_temp_password();
    let host_auth = Arc::new(Mutex::new(HostAuthState::from_settings(settings, temp_pw)));
    let host_toggles = Arc::new(Mutex::new(settings.to_policy_toggles()));
    let (event_tx, event_rx) = async_channel::bounded::<HostServiceEvent>(16);
    let lan_host = Arc::new(Mutex::new(None));
    let last_status = Arc::new(Mutex::new(None));

    if settings.auto_start_host {
        let handle = start_lan_host(
            tokio,
            settings.clone(),
            host_auth.clone(),
            host_toggles.clone(),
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
        event_tx,
        event_rx,
        last_status,
    });
}

struct StarRiftTrayState {
    tray: Tray,
    tokio: TokioHandle,
    window: Option<AnyWindowHandle>,
    resident_enabled: bool,
}

impl Global for StarRiftTrayState {}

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
        TrayMenuItemSpec::action("显示星隙主窗口", TrayCommand::Show),
        TrayMenuItemSpec::action("隐藏到系统托盘", TrayCommand::Hide),
        TrayMenuItemSpec::separator(),
        TrayMenuItemSpec::check(
            "关闭窗口时常驻托盘",
            TrayCommand::Custom("resident".into()),
            resident_enabled,
        ),
        TrayMenuItemSpec::separator(),
        TrayMenuItemSpec::action("退出星隙", TrayCommand::Quit),
    ];

    let mut cfg = TrayConfig::new("io.starrift.starrift")
        .tooltip("星隙 · StarRift 远程桌面")
        .menu(menu);
    if let Ok(icon) = build_starrift_tray_icon() {
        cfg = cfg.icon(icon);
    }

    match Tray::install(cfg) {
        Ok(tray) => {
            cx.set_global(StarRiftTrayState {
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
    if cx.has_global::<StarRiftTrayState>() {
        let state = cx.global_mut::<StarRiftTrayState>();
        state.resident_enabled = enabled;
        let _ = state
            .tray
            .set_check_state(&TrayCommand::Custom("resident".into()), enabled);
    }
}

/// Opens (or activates) the primary StarRift desktop window.
pub fn open_main_window(tokio: TokioHandle, cx: &mut App) -> Option<AnyWindowHandle> {
    if cx.has_global::<StarRiftTrayState>() {
        if let Some(existing) = cx.global::<StarRiftTrayState>().window {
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
        app_id: Some("io.starrift.starrift".into()),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("星隙 · StarRift".into()),
            ..Default::default()
        }),
        ..Default::default()
    };

    match cx.open_window(options, move |window, cx| {
        attach_system_theme_observer(window, cx);
        window.on_window_should_close(cx, handle_window_should_close);
        cx.new(|cx| StarRiftApp::new(tokio, window, cx))
    }) {
        Ok(handle) => {
            let any: AnyWindowHandle = handle.into();
            if cx.has_global::<StarRiftTrayState>() {
                cx.global_mut::<StarRiftTrayState>().window = Some(any);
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
    if cx.has_global::<StarRiftTrayState>() {
        let state = cx.global_mut::<StarRiftTrayState>();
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
            if cx.has_global::<StarRiftTrayState>() {
                let tokio = cx.global::<StarRiftTrayState>().tokio.clone();
                let _ = open_main_window(tokio, cx);
            }
        }
        TrayCommand::Hide => {
            if cx.has_global::<StarRiftTrayState>() {
                let handle = cx.global_mut::<StarRiftTrayState>().window.take();
                if let Some(h) = handle {
                    let _ = h.update(cx, |_, window, _| window.remove_window());
                }
            }
        }
        TrayCommand::Toggle => {
            let is_open = cx
                .has_global::<StarRiftTrayState>()
                .then(|| cx.global::<StarRiftTrayState>().window.is_some())
                .unwrap_or(false);
            if is_open {
                handle_tray_command(TrayCommand::Hide, cx);
            } else {
                handle_tray_command(TrayCommand::Show, cx);
            }
        }
        TrayCommand::Custom(name) if name == "resident" => {
            let next = cx
                .has_global::<StarRiftTrayState>()
                .then(|| !cx.global::<StarRiftTrayState>().resident_enabled)
                .unwrap_or(true);
            apply_tray_resident_mode(next, cx);
            let mut settings = crate::storage::AppSettings::load_or_init();
            settings.tray_resident = next;
            let _ = settings.save_atomic();
        }
        TrayCommand::Quit => {
            log_info("tray", "用户从系统托盘退出星隙");
            cx.quit();
        }
        _ => {}
    }
}

/// Generates a crisp 64×64 anti-aliased StarRift wormhole vortex + starlight rift icon in RGBA.
fn build_starrift_tray_icon() -> liora_tray::Result<TrayIconImage> {
    const SIZE: u32 = 64;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    let cos_a = (-32.0_f32).to_radians().cos();
    let sin_a = (-32.0_f32).to_radians().sin();

    for y in 0..SIZE {
        for x in 0..SIZE {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let cx = fx - 32.0;
            let cy = fy - 32.0;

            // Squircle signed distance field (radius = 15, half-extent = 15)
            let dx = cx.abs() - 16.0;
            let dy = cy.abs() - 16.0;
            let sdf = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - 14.0;
            let bg_alpha = (0.5 - sdf).clamp(0.0, 1.0);
            if bg_alpha <= 0.0 {
                continue;
            }

            // Deep cosmic indigo -> royal blue diagonal gradient
            let t = ((fx + fy) / 128.0).clamp(0.0, 1.0);
            let mut r = 11.0 + (29.0 - 11.0) * t;
            let mut g = 17.0 + (78.0 - 17.0) * t;
            let mut b = 32.0 + (216.0 - 32.0) * t;

            // Subtle central nebula glow
            let radial = (cx.hypot(cy) / 28.0).clamp(0.0, 1.0);
            let glow = (1.0 - radial).powi(2) * 0.30;
            r += (56.0 - r) * glow;
            g += (189.0 - g) * glow;
            b += (248.0 - b) * glow;

            // Rotated wormhole vortex ring (rx = 22, ry = 10)
            let rx_p = cx * cos_a - cy * sin_a;
            let ry_p = cx * sin_a + cy * cos_a;
            let ell = (rx_p / 22.0).hypot(ry_p / 10.0);
            let ring_dist = (ell - 1.0).abs() * 14.5;
            let ring_alpha = (1.6 - ring_dist).clamp(0.0, 1.0);
            if ring_alpha > 0.0 {
                r += (125.0 - r) * ring_alpha;
                g += (211.0 - g) * ring_alpha;
                b += (252.0 - b) * ring_alpha;
            }

            // Diagonal starlight rift bridging (-16, +16) -> (+16, -16)
            let proj = (cx - cy) * 0.707_106_77;
            let perp = (cx + cy).abs() * 0.707_106_77;
            if proj.abs() <= 21.5 {
                let beam_alpha = (1.7 - perp).clamp(0.0, 1.0);
                if beam_alpha > 0.0 {
                    r += (255.0 - r) * beam_alpha;
                    g += (255.0 - g) * beam_alpha;
                    b += (255.0 - b) * beam_alpha;
                }
            }

            // Central singularity + twin endpoint star nodes
            let d_center = cx.hypot(cy);
            let d_ne = (cx - 15.5).hypot(cy + 15.5);
            let d_sw = (cx + 15.5).hypot(cy - 15.5);
            let star_alpha = ((3.4 - d_center)
                .max(3.1 - d_ne)
                .max(2.7 - d_sw))
            .clamp(0.0, 1.0);
            if star_alpha > 0.0 {
                r += (255.0 - r) * star_alpha;
                g += (255.0 - g) * star_alpha;
                b += (255.0 - b) * star_alpha;
            }

            let idx = ((y * SIZE + x) * 4) as usize;
            rgba[idx] = r.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = g.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = b.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = (bg_alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    icon_from_rgba(rgba, SIZE, SIZE)
}
