use gpui::{Context, FontWeight, div, img, prelude::*, px};
use ciri_access::format_device_id;
use liora_core::{Config, ThemeMode};
use liora_icons_lucide::IconName;

use crate::brand_icon::brand_glyph_render_image;
use crate::os_icon::{OsKind, os_icon_render_image};

use super::widgets::{BtnKind, BtnSize, zr_button, sidebar_nav_row, status_dot};
use super::{ZireaelApp, NavPage};

impl ZireaelApp {
    pub(super) fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Config>().theme.clone();
        let devices = self
            .status
            .as_ref()
            .map_or_else(Vec::new, |s| s.devices.clone());
        let dev_count = devices.len();
        let host_name = self
            .status
            .as_ref()
            .map_or_else(|| "本机".into(), |s| s.hostname.clone());
        let my_id_fmt = format_device_id(&self.settings.device_id);
        let paused = self.status.as_ref().is_some_and(|s| s.global_paused);
        let host_running = self.is_host_running();
        let current_theme = self.theme_mode;
        let (theme_label, theme_icon, next_theme) = match current_theme {
            ThemeMode::System => ("自动", IconName::Monitor, ThemeMode::Light),
            ThemeMode::Light => ("浅色", IconName::Sun, ThemeMode::Dark),
            ThemeMode::Dark => ("深色", IconName::Moon, ThemeMode::System),
        };

        let nav_items = [
            (NavPage::Remote, IconName::Monitor, "远程控制", None),
            (
                NavPage::Devices,
                IconName::Laptop,
                "设备列表",
                (dev_count > 0).then_some(dev_count),
            ),
            (NavPage::Files, IconName::Folder, "文件传输", None),
            (NavPage::Settings, IconName::Settings, "设置中心", None),
        ];

        let nav_els: Vec<_> = nav_items
            .into_iter()
            .map(|(page, icon, label, badge)| {
                let active = self.nav == page;
                sidebar_nav_row(
                    ("nav-item", page as u32),
                    &theme,
                    icon,
                    label,
                    badge,
                    active,
                    cx.listener(move |this, _ev, _w, cx| {
                        this.nav = page;
                        if page == NavPage::Devices {
                            this.refresh_online_status(cx);
                            this.refresh_lan_discovery(cx);
                        }
                        cx.notify();
                    }),
                )
            })
            .collect();

        let dark_mode = theme.name == "dark";
        let recent_els: Vec<_> = devices
            .into_iter()
            .take(5)
            .enumerate()
            .map(|(idx, dev)| {
                let key = dev.device_key();
                let is_direct = dev.is_direct();
                let online = self.device_online_state(&dev.peer_id);
                let dev_os = OsKind::detect(
                    &dev.os_kind,
                    &dev.name,
                    &dev.peer_id,
                    &self.settings.device_id,
                );
                let dot_color = if is_direct {
                    theme.info.suppl
                } else if online == Some(true) {
                    theme.success.suppl
                } else {
                    theme.neutral.text_3.opacity(0.45)
                };
                let sub_label = if is_direct {
                    dev.direct.clone().unwrap_or_default()
                } else {
                    format_device_id(&dev.peer_id)
                };
                let hover_bg = theme.neutral.hover;
                let selected = self.selected_device_key.as_deref() == Some(key.as_str())
                    && self.nav == NavPage::Devices;

                div()
                    .id(("side-dev", idx))
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .w_full()
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(8.0))
                    .bg(if selected {
                        theme.neutral.hover
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(move |s| s.bg(hover_bg))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.selected_device_key = Some(key.clone());
                        this.nav = NavPage::Devices;
                        this.refresh_online_status(cx);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .w(px(22.0))
                            .h(px(22.0))
                            .child(
                                img(os_icon_render_image(dev_os, dark_mode))
                                    .w(px(22.0))
                                    .h(px(22.0)),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .bottom(px(-1.0))
                                    .right(px(-1.0))
                                    .child(status_dot(dot_color, 6.5)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.neutral.text_1)
                                    .child(if dev.favorite {
                                        format!("★ {}", dev.name)
                                    } else {
                                        dev.name
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.neutral.text_3)
                                    .child(sub_label),
                            ),
                    )
            })
            .collect();

        let status_dot_color = if paused {
            theme.warning.suppl
        } else if host_running {
            theme.success.suppl
        } else {
            theme.neutral.text_3.opacity(0.45)
        };

        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(236.0))
            .h_full()
            .bg(theme.neutral.card)
            .border_r_1()
            .border_color(theme.neutral.border)
            .px(px(12.0))
            .py(px(16.0))
            .gap(px(14.0))
            // Minimalist single-row brand mark (borderless swallow glyph + title)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .child(
                        img(brand_glyph_render_image(theme.name == "dark"))
                            .w(px(20.0))
                            .h(px(20.0))
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.neutral.text_1)
                            .child("飞燕"),
                    ),
            )
            // Primary navigation
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .w_full()
                    .children(nav_els),
            )
            // Recent devices section
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .pt(px(10.0))
                    .border_t_1()
                    .border_color(theme.neutral.divider)
                    .gap(px(4.0))
                    .when(dev_count > 0, |col| {
                        col.child(
                            div()
                                .px(px(10.0))
                                .pb(px(4.0))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.neutral.text_3)
                                .child("最近设备"),
                        )
                        .children(recent_els)
                    }),
            )
            // Bottom footer: clean hairline-separated host status + theme toggle (no heavy box)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .w_full()
                    .pt(px(12.0))
                    .px(px(6.0))
                    .border_t_1()
                    .border_color(theme.neutral.divider)
                    .child(
                        div()
                            .id("side-local-pill")
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .flex_1()
                            .min_w_0()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                this.nav = NavPage::Remote;
                                cx.notify();
                            }))
                            .child(status_dot(status_dot_color, 8.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.neutral.text_1)
                                            .child(host_name),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.neutral.text_3)
                                            .child(my_id_fmt),
                                    ),
                            ),
                    )
                    .child(zr_button(
                        "side-theme-toggle",
                        &theme,
                        BtnKind::Ghost,
                        BtnSize::Compact,
                        Some(theme_icon),
                        theme_label,
                        cx.listener(move |this, _ev, window, cx| {
                            this.set_theme_mode(next_theme, window, cx);
                        }),
                    )),
            )
    }
}
