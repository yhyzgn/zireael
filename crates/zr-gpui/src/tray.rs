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
use crate::ui::ZireaelApp;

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
    let temp_pw = zr_access::generate_temp_password();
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

    let mut cfg = TrayConfig::new("io.zireael.zireael")
        .tooltip("飞燕 · Zireael 远程桌面")
        .menu(menu);
    if let Ok(icon) = build_zireael_tray_icon() {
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

/// Signed distance to a 2D triangle (negative inside, positive outside).
fn sd_triangle(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32, cx: f32, cy: f32) -> f32 {
    let e0x = bx - ax;
    let e0y = by - ay;
    let e1x = cx - bx;
    let e1y = cy - by;
    let e2x = ax - cx;
    let e2y = ay - cy;

    let v0x = px - ax;
    let v0y = py - ay;
    let v1x = px - bx;
    let v1y = py - by;
    let v2x = px - cx;
    let v2y = py - cy;

    let t0 = ((v0x * e0x + v0y * e0y) / (e0x * e0x + e0y * e0y)).clamp(0.0, 1.0);
    let t1 = ((v1x * e1x + v1y * e1y) / (e1x * e1x + e1y * e1y)).clamp(0.0, 1.0);
    let t2 = ((v2x * e2x + v2y * e2y) / (e2x * e2x + e2y * e2y)).clamp(0.0, 1.0);

    let d0 = (v0x - e0x * t0).hypot(v0y - e0y * t0);
    let d1 = (v1x - e1x * t1).hypot(v1y - e1y * t1);
    let d2 = (v2x - e2x * t2).hypot(v2y - e2y * t2);
    let min_d = d0.min(d1).min(d2);

    let c0 = e0x * v0y - e0y * v0x;
    let c1 = e1x * v1y - e1y * v1x;
    let c2 = e2x * v2y - e2y * v2x;
    let inside = (c0 >= 0.0 && c1 >= 0.0 && c2 >= 0.0) || (c0 <= 0.0 && c1 <= 0.0 && c2 <= 0.0);
    if inside { -min_d } else { min_d }
}

/// Generates a crisp 64×64 anti-aliased Zireael (swallow soaring through a teal rift) icon in RGBA.
fn build_zireael_tray_icon() -> liora_tray::Result<TrayIconImage> {
    const SIZE: u32 = 64;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    let cos_a = (-30.0_f32).to_radians().cos();
    let sin_a = (-30.0_f32).to_radians().sin();

    for y in 0..SIZE {
        for x in 0..SIZE {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let cx = fx - 32.0;
            let cy = fy - 32.0;

            // Squircle signed distance field
            let dx = cx.abs() - 16.0;
            let dy = cy.abs() - 16.0;
            let sdf = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - 14.0;
            let bg_alpha = (0.5 - sdf).clamp(0.0, 1.0);
            if bg_alpha <= 0.0 {
                continue;
            }

            // Midnight ocean -> Elder Blood emerald teal diagonal gradient
            let t = ((fx + fy) / 128.0).clamp(0.0, 1.0);
            let mut r = 7.0 + (15.0 - 7.0) * t;
            let mut g = 19.0 + (82.0 - 19.0) * t;
            let mut b = 26.0 + (87.0 - 26.0) * t;

            // Central emerald glow
            let radial = (cx.hypot(cy) / 28.0).clamp(0.0, 1.0);
            let glow = (1.0 - radial).powi(2) * 0.34;
            r += (52.0 - r) * glow;
            g += (211.0 - g) * glow;
            b += (153.0 - b) * glow;

            // Tilted spacetime portal ring
            let rx_p = cx * cos_a - cy * sin_a;
            let ry_p = cx * sin_a + cy * cos_a;
            let ell = (rx_p / 22.5).hypot(ry_p / 9.5);
            let ring_dist = (ell - 1.0).abs() * 14.0;
            let ring_alpha = ((1.4 - ring_dist).clamp(0.0, 1.0)) * 0.85;
            if ring_alpha > 0.0 {
                r += (52.0 - r) * ring_alpha;
                g += (211.0 - g) * ring_alpha;
                b += (153.0 - b) * ring_alpha;
            }

            // Lower secondary wing (teal-cyan)
            let d_sub = sd_triangle(fx, fy, 29.0, 31.0, 47.0, 29.0, 35.0, 36.0);
            let sub_alpha = (0.6 - d_sub).clamp(0.0, 1.0);
            if sub_alpha > 0.0 {
                r += (103.0 - r) * sub_alpha;
                g += (232.0 - g) * sub_alpha;
                b += (249.0 - b) * sub_alpha;
            }

            // Main swallow body + swept upper wing + forked tail (crisp silver-white)
            let d_body = sd_triangle(fx, fy, 51.0, 14.0, 28.0, 32.0, 35.0, 36.0);
            let d_wing = sd_triangle(fx, fy, 18.0, 16.0, 34.0, 25.0, 30.0, 32.0);
            let d_tail1 = sd_triangle(fx, fy, 16.0, 42.0, 30.0, 30.0, 29.0, 36.0);
            let d_tail2 = sd_triangle(fx, fy, 23.0, 48.0, 34.0, 34.0, 28.0, 34.0);
            let d_swallow = d_body.min(d_wing).min(d_tail1).min(d_tail2);
            let swallow_alpha = (0.6 - d_swallow).clamp(0.0, 1.0);
            if swallow_alpha > 0.0 {
                r += (245.0 - r) * swallow_alpha;
                g += (253.0 - g) * swallow_alpha;
                b += (255.0 - b) * swallow_alpha;
            }

            // Northeast portal spark
            let d_ne = (fx - 51.5).hypot(fy - 13.5);
            let spark_alpha = (2.6 - d_ne).clamp(0.0, 1.0);
            if spark_alpha > 0.0 {
                r += (255.0 - r) * spark_alpha;
                g += (255.0 - g) * spark_alpha;
                b += (255.0 - b) * spark_alpha;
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
