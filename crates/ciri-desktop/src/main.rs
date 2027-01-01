#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod brand_icon;
mod clipboard_files;
mod diagnostics;
mod engine;
mod host_backend;
mod host_control;
mod lan_discovery;
mod os_icon;
mod port_forward;
mod privacy_curtain;
mod qr_share;
mod remote_terminal;
mod storage;
mod transfer;
mod tray;
mod ui;
mod viewport;

use gpui::App;
use liora_components::init_liora_with_options;
use liora_core::{FontConfig, Options, ThemeMode};
use liora_icons::IconAssetSource;

use crate::storage::AppSettings;

fn main() {
    let start_minimized = std::env::args().any(|a| a == "--minimized");
    let startup_settings = AppSettings::load_or_init();
    diagnostics::init_logging(startup_settings.trace_logging);

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(4)
        .thread_name("sr-tokio")
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("failed to initialize tokio runtime: {err}");
            std::process::exit(1);
        }
    };
    let tokio_handle = runtime.handle().clone();
    let initial_theme = match startup_settings.resolved_theme_key() {
        "light" => ThemeMode::Light,
        "dark" => ThemeMode::Dark,
        _ => ThemeMode::System,
    };
    let tray_resident = startup_settings.tray_resident;

    gpui_platform::application()
        .with_assets(IconAssetSource)
        .run(move |cx: &mut App| {
            // Prefer crisp static CJK/UI fonts across macOS/Windows/Linux and avoid
            // falling back to Android's legacy `Droid Sans Fallback` or VF Thin(100) masters.
            let font_config = FontConfig::system().with_ui_families([
                "PingFang SC",
                "Microsoft YaHei",
                "MiSans",
                "HarmonyOS Sans SC",
                "Source Han Sans SC",
                "WenQuanYi Micro Hei",
                "LXGW WenKai",
                "Noto Sans",
                "Adwaita Sans",
            ]);
            init_liora_with_options(
                cx,
                Options::system()
                    .with_theme_mode(initial_theme)
                    .with_fonts(font_config),
            );
            tray::init_host_runtime(&tokio_handle, &startup_settings, cx);
            tray::init_tray(tokio_handle.clone(), tray_resident, cx);
            if !(start_minimized && tray_resident) {
                if tray::open_main_window(tokio_handle.clone(), cx).is_none() {
                    eprintln!("failed to open Zireael window");
                    cx.quit();
                }
            }
        });

    drop(runtime);
}
