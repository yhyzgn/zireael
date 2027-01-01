use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyWindowHandle, App, Context, FocusHandle, FontWeight, Global,
    KeyDownEvent, ObjectFit, Render, SharedString, Window, WindowBounds, WindowOptions, div, img,
    prelude::*, px, rgb, rgba,
};
use ciri_access::FixedPasswordHash;
use liora_core::ui_font_family;
use liora_icons::Icon;
use liora_icons_lucide::IconName;

use crate::diagnostics::log_info;

#[derive(Clone, Debug)]
pub enum PrivacyUnlockPolicy {
    Shortcut,
    Password {
        hash: FixedPasswordHash,
        label: String,
    },
}

#[derive(Clone, Debug)]
pub struct PrivacyCurtainSpec {
    pub use_wallpaper: bool,
    pub wallpaper_path: Option<PathBuf>,
    pub title_text: String,
    pub all_monitors: bool,
    pub is_preview: bool,
    pub unlock_policy: PrivacyUnlockPolicy,
}

#[derive(Default)]
struct PrivacyCurtainGlobal {
    windows: Vec<AnyWindowHandle>,
}

impl Global for PrivacyCurtainGlobal {}

struct PrivacyCurtainView {
    spec: PrivacyCurtainSpec,
    focus_handle: FocusHandle,
    ui_font: Option<SharedString>,
    typed_password: String,
    unlock_error: Option<String>,
    shake_nonce: usize,
    dot_nonce: usize,
    clock_time: String,
    clock_date: String,
}

impl PrivacyCurtainView {
    fn dismiss_all(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.remove_window();
        cx.defer(|cx| hide_privacy_curtain(cx));
    }

    fn try_unlock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.spec.unlock_policy {
            PrivacyUnlockPolicy::Shortcut => {
                self.dismiss_all(window, cx);
            }
            PrivacyUnlockPolicy::Password { hash, .. } => {
                let candidate = self.typed_password.trim();
                if candidate.is_empty() {
                    self.unlock_error = Some("请输入解锁密码".into());
                    self.shake_nonce = self.shake_nonce.saturating_add(1);
                    cx.notify();
                    return;
                }
                if hash.verify(candidate) {
                    self.unlock_error = None;
                    self.typed_password.clear();
                    self.dismiss_all(window, cx);
                } else {
                    self.unlock_error = Some("密码错误，请重试".into());
                    self.typed_password.clear();
                    self.shake_nonce = self.shake_nonce.saturating_add(1);
                    cx.notify();
                }
            }
        }
    }

    fn handle_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let requires_password = matches!(
            self.spec.unlock_policy,
            PrivacyUnlockPolicy::Password { .. }
        );
        match ev.keystroke.key.as_str() {
            "escape" => {
                if !requires_password || self.spec.is_preview {
                    self.dismiss_all(window, cx);
                } else if !self.typed_password.is_empty() {
                    self.typed_password.clear();
                    self.unlock_error = None;
                    cx.notify();
                }
            }
            "enter" | "return" if requires_password => {
                self.try_unlock(window, cx);
            }
            "backspace" if requires_password => {
                if self.typed_password.pop().is_some() {
                    self.unlock_error = None;
                    cx.notify();
                }
            }
            _ if requires_password
                && !ev.keystroke.modifiers.control
                && !ev.keystroke.modifiers.alt
                && !ev.keystroke.modifiers.platform =>
            {
                if let Some(ch) = ev.keystroke.key_char.as_deref() {
                    if !ch.is_empty()
                        && !ch.chars().any(char::is_control)
                        && self.typed_password.len() < 64
                    {
                        self.typed_password.push_str(ch);
                        self.dot_nonce = self.dot_nonce.saturating_add(1);
                        self.unlock_error = None;
                        cx.notify();
                    }
                }
            }
            _ => {}
        }
    }
}

impl Render for PrivacyCurtainView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = if self.spec.title_text.trim().is_empty() {
            "飞燕远程维护中 · 隐私保护已开启".to_owned()
        } else {
            self.spec.title_text.clone()
        };
        let requires_password = matches!(
            self.spec.unlock_policy,
            PrivacyUnlockPolicy::Password { .. }
        );
        let is_preview = self.spec.is_preview;
        let has_input = !self.typed_password.is_empty();
        let has_error = self.unlock_error.is_some();
        let dot_count = self.typed_password.chars().count().min(18);
        let placeholder = match &self.spec.unlock_policy {
            PrivacyUnlockPolicy::Password { label, .. } => format!("输入{label}"),
            PrivacyUnlockPolicy::Shortcut => String::new(),
        };
        let hint = match &self.spec.unlock_policy {
            PrivacyUnlockPolicy::Shortcut => {
                if is_preview {
                    "按 Esc 或点击任意处退出预览".to_owned()
                } else {
                    "按 Esc 可紧急退出 · 远端断开自动恢复".to_owned()
                }
            }
            PrivacyUnlockPolicy::Password { .. } => {
                "输入密码后按回车解锁 · 远端断开自动恢复桌面".to_owned()
            }
        };

        let wallpaper = self
            .spec
            .use_wallpaper
            .then(|| self.spec.wallpaper_path.clone())
            .flatten()
            .filter(|p| p.is_file());

        let mut root = div()
            .id("privacy-curtain-root")
            .relative()
            .size_full()
            .bg(rgb(0x09090B))
            .overflow_hidden()
            .when_some(self.ui_font.clone(), |el, font| el.font_family(font))
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                this.handle_key(ev, window, cx);
            }));

        if is_preview && !requires_password {
            root = root.on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _ev, window, cx| {
                    this.dismiss_all(window, cx);
                }),
            );
        }

        // Layer 1: Background (custom wallpaper + cinematic scrim, OR breathing midnight aurora)
        if let Some(path) = wallpaper {
            root = root
                .child(img(path).size_full().object_fit(ObjectFit::Cover))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .bg(rgba(0x050A1466)),
                );
        } else {
            root = root
                .child(
                    div()
                        .absolute()
                        .top(px(-140.0))
                        .left(px(-120.0))
                        .w(px(640.0))
                        .h(px(640.0))
                        .rounded_full()
                        .bg(rgba(0xFFFFFF12))
                        .with_animation(
                            "privacy-aurora-1",
                            Animation::new(Duration::from_secs(6)).repeat(),
                            |el, delta| {
                                let wave = (delta * std::f32::consts::TAU).sin() * 0.5 + 0.5;
                                el.opacity(0.65 + wave * 0.35)
                            },
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .bottom(px(-180.0))
                        .right(px(-100.0))
                        .w(px(600.0))
                        .h(px(600.0))
                        .rounded_full()
                        .bg(rgba(0xA1A1AA10))
                        .with_animation(
                            "privacy-aurora-2",
                            Animation::new(Duration::from_secs(8)).repeat(),
                            |el, delta| {
                                let wave = (delta * std::f32::consts::TAU).cos() * 0.5 + 0.5;
                                el.opacity(0.55 + wave * 0.45)
                            },
                        ),
                );
        }

        // Layer 2: Top-right subtle preview exit pill (only in preview mode)
        if is_preview {
            root = root.child(
                div()
                    .id("privacy-exit-preview")
                    .absolute()
                    .top(px(24.0))
                    .right(px(28.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .h(px(32.0))
                    .px(px(14.0))
                    .rounded_full()
                    .bg(rgba(0x0F172A99))
                    .border_1()
                    .border_color(rgba(0xFFFFFF2E))
                    .hover(|s| s.bg(rgba(0x0F172ACC)))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _ev, window, cx| {
                        this.dismiss_all(window, cx);
                    }))
                    .child(
                        Icon::new(IconName::X)
                            .size_units(13.0)
                            .color(rgba(0xF1F5F9EE).into()),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgba(0xF1F5F9EE))
                            .child("退出预览 (Esc)"),
                    ),
            );
        }

        // Layer 3: Balanced eye-level centered composition with smooth entrance rise + fade
        let hero_clock = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(px(18.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgba(0xE2E8F0EB))
                    .child(self.clock_date.clone()),
            )
            .child(
                div()
                    .text_size(px(82.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(px(88.0))
                    .text_color(rgba(0xFFFFFFF7))
                    .child(self.clock_time.clone()),
            )
            .with_animation(
                "privacy-clock-enter",
                Animation::new(Duration::from_millis(420)),
                |el, delta| {
                    let ease = 1.0 - (1.0 - delta).powi(3);
                    el.opacity(ease).mt(px((1.0 - ease) * 18.0))
                },
            );

        // Frosted circular emblem with gentle ambient breathing ring
        let avatar_badge = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(12.0))
            .child(
                div()
                    .w(px(64.0))
                    .h(px(64.0))
                    .rounded_full()
                    .bg(rgba(0xFFFFFF22))
                    .border_1()
                    .border_color(rgba(0xFFFFFF50))
                    .shadow_lg()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(IconName::Shield)
                            .size_units(28.0)
                            .color(gpui::white().into()),
                    )
                    .with_animation(
                        "privacy-avatar-pulse",
                        Animation::new(Duration::from_secs(4)).repeat(),
                        |el, delta| {
                            let wave = (delta * std::f32::consts::TAU).sin() * 0.5 + 0.5;
                            el.opacity(0.86 + wave * 0.14)
                        },
                    ),
            )
            .child(
                div()
                    .text_size(px(16.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgba(0xFFFFFFF5))
                    .child(title),
            );

        let mut unlock_cluster = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(16.0))
            .child(avatar_badge);

        if requires_password {
            let caret = div()
                .w(px(2.0))
                .h(px(17.0))
                .rounded_full()
                .bg(rgba(0xFFFFFFEE))
                .with_animation(
                    "privacy-caret-blink",
                    Animation::new(Duration::from_millis(1050)).repeat(),
                    |el, delta| {
                        let wave = (delta * std::f32::consts::TAU).cos() * 0.5 + 0.5;
                        el.opacity(0.15 + wave * 0.85)
                    },
                );

            let input_content = if has_input {
                let mut dots = div().flex().items_center().gap(px(8.0));
                for i in 0..dot_count {
                    let is_newest = i + 1 == dot_count;
                    let dot = div().w(px(8.0)).h(px(8.0)).rounded_full().bg(gpui::white());
                    if is_newest && self.dot_nonce > 0 {
                        dots = dots.child(dot.with_animation(
                            ("privacy-dot-pop", self.dot_nonce),
                            Animation::new(Duration::from_millis(180)),
                            |el, delta| {
                                let ease = 1.0 - (1.0 - delta).powi(3);
                                let sz =
                                    4.0 + 4.0 * ease + (delta * std::f32::consts::PI).sin() * 1.8;
                                el.w(px(sz)).h(px(sz)).opacity(0.5 + 0.5 * ease)
                            },
                        ));
                    } else {
                        dots = dots.child(dot);
                    }
                }
                dots.child(caret).into_any_element()
            } else {
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(caret)
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(rgba(0xE2E8F0CC))
                            .child(placeholder),
                    )
                    .into_any_element()
            };

            let capsule_border = if has_error {
                rgba(0xF87171DD)
            } else if has_input {
                rgba(0xFFFFFF70)
            } else {
                rgba(0xFFFFFF4A)
            };

            let submit_bg = if has_input {
                rgba(0x27272AF2)
            } else {
                rgba(0xFFFFFF26)
            };
            let submit_hover = if has_input {
                rgba(0x3F3F46FF)
            } else {
                rgba(0xFFFFFF40)
            };

            let capsule = div()
                .id("privacy-glass-capsule")
                .w(px(292.0))
                .h(px(44.0))
                .pl(px(18.0))
                .pr(px(6.0))
                .rounded_full()
                .bg(rgba(0x0F172AA8))
                .border_1()
                .border_color(capsule_border)
                .shadow_lg()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .cursor_text()
                        .flex()
                        .items_center()
                        .child(input_content),
                )
                .child(
                    div()
                        .id("privacy-unlock-submit")
                        .w(px(32.0))
                        .h(px(32.0))
                        .rounded_full()
                        .bg(submit_bg)
                        .hover(move |s| s.bg(submit_hover))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _ev, window, cx| {
                            this.try_unlock(window, cx);
                        }))
                        .child(
                            Icon::new(IconName::ArrowRight)
                                .size_units(15.5)
                                .color(gpui::white().into()),
                        ),
                );

            let animated_capsule = if self.shake_nonce > 0 {
                capsule
                    .with_animation(
                        ("privacy-shake", self.shake_nonce),
                        Animation::new(Duration::from_millis(360)),
                        |el, delta| {
                            let decay = 1.0 - delta;
                            let offset = (delta * std::f32::consts::TAU * 3.0).sin() * 12.0 * decay;
                            el.ml(px(offset))
                        },
                    )
                    .into_any_element()
            } else {
                capsule.into_any_element()
            };

            unlock_cluster = unlock_cluster.child(animated_capsule);

            if let Some(err) = self.unlock_error.clone() {
                unlock_cluster = unlock_cluster.child(
                    div()
                        .px(px(14.0))
                        .py(px(5.0))
                        .rounded_full()
                        .bg(rgba(0xDC2626D8))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(gpui::white())
                        .child(err)
                        .with_animation(
                            ("privacy-err-pop", self.shake_nonce),
                            Animation::new(Duration::from_millis(220)),
                            |el, delta| {
                                let ease = 1.0 - (1.0 - delta).powi(3);
                                el.opacity(ease)
                            },
                        ),
                );
            }
        }

        unlock_cluster = unlock_cluster.child(
            div()
                .text_size(px(12.0))
                .text_color(rgba(0xCBD5E1C4))
                .child(hint),
        );

        let animated_unlock = unlock_cluster.with_animation(
            "privacy-unlock-enter",
            Animation::new(Duration::from_millis(520)),
            |el, delta| {
                let ease = 1.0 - (1.0 - delta).powi(3);
                el.opacity(ease).mt(px((1.0 - ease) * 26.0))
            },
        );

        // Centered visual sweet-spot (slightly above vertical center, never pushed to bottom edge)
        root.child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .pb(px(48.0))
                .gap(px(56.0))
                .child(hero_clock)
                .child(animated_unlock),
        )
    }
}

fn parse_clock_output(raw: &str) -> Option<(String, String)> {
    let parts: Vec<&str> = raw.trim().split('|').collect();
    if parts.len() != 3 {
        return None;
    }
    let weekday = match parts[2].trim() {
        "1" | "Monday" | "Mon" | "周一" | "星期一" => "星期一",
        "2" | "Tuesday" | "Tue" | "周二" | "星期二" => "星期二",
        "3" | "Wednesday" | "Wed" | "周三" | "星期三" => "星期三",
        "4" | "Thursday" | "Thu" | "周四" | "星期四" => "星期四",
        "5" | "Friday" | "Fri" | "周五" | "星期五" => "星期五",
        "6" | "Saturday" | "Sat" | "周六" | "星期六" => "星期六",
        "7" | "0" | "Sunday" | "Sun" | "周日" | "星期日" => "星期日",
        other => other,
    };
    Some((parts[0].trim().to_owned(), format!("{} {}", parts[1].trim(), weekday)))
}

fn current_local_clock() -> (String, String) {
    #[cfg(unix)]
    {
        if let Ok(out) = Command::new("date").arg("+%H:%M|%m月%d日|%u").output() {
            if out.status.success() {
                if let Some(parsed) = parse_clock_output(&String::from_utf8_lossy(&out.stdout)) {
                    return parsed;
                }
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("powershell");
        if let Ok(out) = crate::host_control::hide_windows_console(&mut cmd)
            .args([
                "-NoProfile",
                "-WindowStyle",
                "Hidden",
                "-Command",
                "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; $d = Get-Date; \"{0:HH:mm}|{0:MM}月{0:dd}日|{1}\" -f $d, [int]$d.DayOfWeek",
            ])
            .output()
        {
            if out.status.success() {
                if let Some(parsed) = parse_clock_output(&String::from_utf8_lossy(&out.stdout)) {
                    return parsed;
                }
            }
        }
    }
    ("飞燕".into(), "隐私保护已开启".into())
}

fn spawn_curtain_view(
    spec: PrivacyCurtainSpec,
    window: &mut Window,
    cx: &mut App,
) -> gpui::Entity<PrivacyCurtainView> {
    let focus_handle = cx.focus_handle();
    if !spec.is_preview {
        let excluded = ciri_wayland_grab::configure_privacy_curtain_window(window, true);
        if excluded {
            log_info("privacy", "已启用系统级采集排除与鼠标穿透（远端可正常查看与操控桌面）");
        }
    } else {
        focus_handle.focus(window, cx);
    }
    let ui_font = ui_font_family(cx);
    let (clock_time, clock_date) = current_local_clock();
    cx.new(|cx| {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(15))
                    .await;
                let (t, d) = current_local_clock();
                if this
                    .update(cx, |view: &mut PrivacyCurtainView, cx| {
                        if view.clock_time != t || view.clock_date != d {
                            view.clock_time = t;
                            view.clock_date = d;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        PrivacyCurtainView {
            spec,
            focus_handle,
            ui_font,
            typed_password: String::new(),
            unlock_error: None,
            shake_nonce: 0,
            dot_nonce: 0,
            clock_time,
            clock_date,
        }
    })
}

/// Opens fullscreen privacy curtain windows across all displays (or primary display only).
pub fn show_privacy_curtain(spec: PrivacyCurtainSpec, cx: &mut App) {
    hide_privacy_curtain(cx);

    let displays = cx.displays();
    // On Linux Wayland, gpui_linux currently calls `xdg_toplevel.set_fullscreen(None)`
    // ignoring `display_id`, so opening multiple fullscreen windows stacks them on the
    // active monitor. Cap to 1 window on Linux until gpui_linux passes `Some(&wl_output)`.
    let multi_ok = spec.all_monitors && !cfg!(target_os = "linux");
    let targets: Vec<_> = if multi_ok && !displays.is_empty() {
        displays
    } else {
        displays.into_iter().take(1).collect()
    };

    let mut handles = Vec::new();
    if targets.is_empty() {
        let options = WindowOptions {
            app_id: Some("io.zireael.zireael.privacy".into()),
            titlebar: None,
            is_movable: false,
            is_resizable: false,
            focus: spec.is_preview,
            ..Default::default()
        };
        let s = spec.clone();
        if let Ok(h) = cx.open_window(options, move |window, cx| spawn_curtain_view(s, window, cx)) {
            handles.push(h.into());
        }
    } else {
        for display in targets {
            let options = WindowOptions {
                app_id: Some("io.zireael.zireael.privacy".into()),
                display_id: Some(display.id()),
                window_bounds: Some(WindowBounds::Fullscreen(display.bounds())),
                titlebar: None,
                is_movable: false,
                is_resizable: false,
                focus: spec.is_preview,
                ..Default::default()
            };
            let s = spec.clone();
            if let Ok(h) =
                cx.open_window(options, move |window, cx| spawn_curtain_view(s, window, cx))
            {
                handles.push(h.into());
            }
        }
    }

    let count = handles.len();
    if cx.has_global::<PrivacyCurtainGlobal>() {
        cx.global_mut::<PrivacyCurtainGlobal>().windows = handles;
    } else {
        cx.set_global(PrivacyCurtainGlobal { windows: handles });
    }
    log_info("privacy", &format!("已展开多屏隐私幕布 ({count} 块屏幕)"));
}

/// Closes every active privacy curtain window cleanly.
pub fn hide_privacy_curtain(cx: &mut App) {
    if !cx.has_global::<PrivacyCurtainGlobal>() {
        return;
    }
    let old = std::mem::take(&mut cx.global_mut::<PrivacyCurtainGlobal>().windows);
    if !old.is_empty() {
        for handle in old {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
        log_info("privacy", "已关闭隐私幕布并恢复桌面显示");
    }
}

#[cfg(test)]
mod tests {
    use super::parse_clock_output;

    #[test]
    fn parse_clock_output_supports_unix_and_windows_weekdays() {
        assert_eq!(
            parse_clock_output("17:30|12月30日|3\n"),
            Some(("17:30".into(), "12月30日 星期三".into()))
        );
        assert_eq!(
            parse_clock_output("09:05|01月01日|0"),
            Some(("09:05".into(), "01月01日 星期日".into()))
        );
        assert_eq!(
            parse_clock_output("23:59|05月01日|Sunday"),
            Some(("23:59".into(), "05月01日 星期日".into()))
        );
        assert_eq!(parse_clock_output("malformed"), None);
    }
}
