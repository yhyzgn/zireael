use gpui::{Context, FontWeight, div, img, prelude::*, px};
use ciri_access::format_device_id;
use liora_components::Divider;
use liora_core::Config;
use liora_icons_lucide::IconName;

use crate::os_icon::{OsKind, os_icon_render_image};

use super::widgets::{
    BtnKind, BtnSize, bento_card, inset_panel, zr_button, meta_pill, page_header, status_pill,
};
use super::{ZireaelApp, NavPage, SettingsTab};

impl ZireaelApp {
    pub(super) fn render_home(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Config>().theme.clone();
        let my_id_raw = self.settings.device_id.clone();
        let my_id_fmt = format_device_id(&my_id_raw);
        let temp_pw = self.temp_password.clone();
        let temp_enabled = self.settings.allow_temp_password;
        let fixed_enabled =
            self.settings.fixed_password_enabled && self.settings.fixed_password_hash.is_some();
        let show_temp = self.show_temp_password;
        let host_running = self.is_host_running();
        let paused = self.status.as_ref().is_some_and(|s| s.global_paused);

        let status_raw = self.lan_host_status.as_deref().unwrap_or("");
        let host_starting = host_running && status_raw.contains("正在上线");
        let host_busy = host_running
            && (status_raw.contains("连接中") || status_raw.contains("已接入"));
        let host_has_err = !host_running && status_raw.contains("已停止:");

        let host_pill = if paused {
            status_pill(
                "已暂停接入",
                theme.warning.suppl,
                theme.warning.light_9,
                theme.warning.base,
            )
        } else if host_starting {
            status_pill(
                "正在上线",
                theme.primary.base,
                theme.primary.light_9,
                theme.primary.base,
            )
        } else if host_busy {
            status_pill(
                "远端连接中",
                theme.primary.base,
                theme.primary.light_9,
                theme.primary.base,
            )
        } else if host_running {
            status_pill(
                "就绪 · 可被控",
                theme.success.suppl,
                theme.success.light_9,
                theme.success.base,
            )
        } else if host_has_err {
            status_pill(
                "服务异常",
                theme.danger.base,
                theme.danger.light_9,
                theme.danger.base,
            )
        } else {
            status_pill(
                "未开启",
                theme.neutral.text_3.opacity(0.6),
                theme.neutral.hover,
                theme.neutral.text_3,
            )
        };

        let host_footer_text = if host_running {
            let trimmed = status_raw.strip_prefix("就绪 · ").unwrap_or(status_raw);
            if trimmed.is_empty() {
                format!("服务器 {}", self.settings.server_addr)
            } else {
                trimmed.to_owned()
            }
        } else if host_has_err {
            status_raw.to_owned()
        } else if self.settings.has_relay_server() {
            format!("中继服务器 {}", self.settings.server_addr)
        } else {
            "请先在设置中配置服务器地址".to_owned()
        };
        let host_footer_color = if host_has_err {
            theme.danger.base
        } else {
            theme.neutral.text_3
        };

        let temp_display = if !temp_enabled {
            "未启用".to_owned()
        } else if show_temp {
            temp_pw.clone()
        } else {
            "• • • • • •".to_owned()
        };

        let mut temp_actions = div().flex().items_center().gap(px(6.0));
        if temp_enabled {
            let pw_copy = temp_pw.clone();
            temp_actions = temp_actions
                .child(zr_button(
                    "home-toggle-temp-vis",
                    &theme,
                    BtnKind::Ghost,
                    BtnSize::Compact,
                    Some(if show_temp {
                        IconName::EyeOff
                    } else {
                        IconName::Eye
                    }),
                    if show_temp { "隐藏" } else { "显示" },
                    cx.listener(|this, _ev, _w, cx| {
                        this.show_temp_password = !this.show_temp_password;
                        cx.notify();
                    }),
                ))
                .child(zr_button(
                    "home-refresh-temp",
                    &theme,
                    BtnKind::Ghost,
                    BtnSize::Compact,
                    Some(IconName::RefreshCw),
                    "刷新",
                    cx.listener(|this, _ev, _w, cx| {
                        this.rotate_temp_password(cx);
                    }),
                ))
                .child(zr_button(
                    "home-copy-temp",
                    &theme,
                    BtnKind::Ghost,
                    BtnSize::Compact,
                    Some(IconName::Copy),
                    "复制",
                    cx.listener(move |this, _ev, _w, cx| {
                        this.copy_text("临时密码", pw_copy.clone(), cx);
                    }),
                ));
        }

        let host_toggle_btn = zr_button(
            "home-toggle-host",
            &theme,
            if host_running {
                BtnKind::DangerSoft
            } else {
                BtnKind::Primary
            },
            BtnSize::Regular,
            Some(if host_running {
                IconName::PowerOff
            } else {
                IconName::Power
            }),
            if host_running {
                "停止被控服务"
            } else {
                "开启允许连接"
            },
            cx.listener(|this, _ev, _w, cx| {
                this.toggle_host_service(cx);
            }),
        );

        let left_card = bento_card(&theme)
            .gap(px(16.0))
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(16.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .child(
                                        img(os_icon_render_image(
                                            OsKind::current(),
                                            theme.name == "dark",
                                        ))
                                        .w(px(34.0))
                                        .h(px(34.0))
                                        .flex_none(),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .text_size(px(15.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.neutral.text_1)
                                                    .child("允许远端控制本机"),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.neutral.text_3)
                                                    .child(format!(
                                                        "当前系统 {} · 将识别码与密码告知对方即可接入",
                                                        OsKind::current().label()
                                                    )),
                                            ),
                                    ),
                            )
                            .child(host_pill),
                    )
                    .child(
                        inset_panel(&theme)
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.neutral.text_3)
                                    .child("本机识别码"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.0))
                                    .child(
                                        div()
                                            .text_size(px(28.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(theme.neutral.text_1)
                                            .child(my_id_fmt),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .child(zr_button(
                                                "home-copy-id",
                                                &theme,
                                                BtnKind::Ghost,
                                                BtnSize::Compact,
                                                Some(IconName::Copy),
                                                "复制",
                                                cx.listener(move |this, _ev, _w, cx| {
                                                    this.copy_text("识别码", my_id_raw.clone(), cx);
                                                }),
                                            ))
                                            .child(zr_button(
                                                "home-qr-id",
                                                &theme,
                                                BtnKind::Ghost,
                                                BtnSize::Compact,
                                                Some(IconName::QrCode),
                                                "连接二维码",
                                                cx.listener(|this, _ev, _w, cx| {
                                                    this.open_qr_show_device_id(cx);
                                                }),
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        inset_panel(&theme)
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.neutral.text_3)
                                    .child("临时随机密码"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_size(px(20.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if temp_enabled {
                                                theme.neutral.text_1
                                            } else {
                                                theme.neutral.text_3
                                            })
                                            .child(temp_display),
                                    )
                                    .child(temp_actions),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(4.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.neutral.text_2)
                                            .child("固定密码（无人值守）"),
                                    )
                                    .child(if fixed_enabled {
                                        meta_pill(
                                            "已启用",
                                            theme.success.light_9,
                                            theme.success.base,
                                        )
                                    } else {
                                        meta_pill("未设置", theme.neutral.hover, theme.neutral.text_3)
                                    }),
                            )
                            .child(zr_button(
                                "home-goto-sec",
                                &theme,
                                BtnKind::Ghost,
                                BtnSize::Compact,
                                Some(IconName::Settings),
                                "安全设置",
                                cx.listener(|this, _ev, _w, cx| {
                                    this.open_settings_tab(SettingsTab::Security, cx);
                                }),
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(Divider::new())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(host_footer_color)
                                    .truncate()
                                    .child(host_footer_text),
                            )
                            .child(host_toggle_btn),
                    ),
            );

        let right_card = bento_card(&theme)
            .gap(px(16.0))
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(15.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.neutral.text_1)
                                    .child("控制远端设备"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.neutral.text_3)
                                    .child("输入对方机器识别码，回车即可连接"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.neutral.text_2)
                                            .child("远端机器识别码"),
                                    )
                                    .child(zr_button(
                                        "home-scan-qr-id",
                                        &theme,
                                        BtnKind::Ghost,
                                        BtnSize::Compact,
                                        Some(IconName::ScanQrCode),
                                        "识别二维码",
                                        cx.listener(|this, _ev, _w, cx| {
                                            this.open_qr_scan(
                                                crate::qr_share::QrShareKind::Connect,
                                                cx,
                                            );
                                        }),
                                    )),
                            )
                            .child(self.quick_target_input.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.neutral.text_2)
                                    .child("访问密码"),
                            )
                            .child(self.quick_password_input.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.neutral.text_2)
                                    .child("设备备注（选填）"),
                            )
                            .child(self.quick_name_input.clone()),
                    )
                    .child(self.quick_remember_checkbox.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(Divider::new())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.neutral.text_3)
                                    .child("支持连接后直接 Ctrl+C / Ctrl+V 跨设备复制粘贴文字与文件"),
                            )
                            .child(zr_button(
                                "home-btn-connect",
                                &theme,
                                BtnKind::Primary,
                                BtnSize::Regular,
                                Some(IconName::Play),
                                "远程控制",
                                cx.listener(|this, _ev, window, cx| {
                                    this.connect_from_quick_form(window, cx);
                                }),
                            )),
                    ),
            );

        let server_badge = if self.settings.has_relay_server() {
            status_pill(
                format!("服务器 {}", self.settings.server_addr),
                theme.primary.base,
                theme.primary.light_9,
                theme.primary.base,
            )
            .into_any_element()
        } else {
            status_pill(
                "未配置服务器",
                theme.warning.suppl,
                theme.warning.light_9,
                theme.warning.base,
            )
            .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(20.0))
            .child(page_header(
                &theme,
                "远程控制",
                "端到端加密桌面控制与文件传输",
                Some(server_badge),
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(20.0))
                    .w_full()
                    .items_stretch()
                    .child(div().flex().flex_1().min_w_0().child(left_card))
                    .child(div().flex().flex_1().min_w_0().child(right_card)),
            )
    }

    pub(super) fn open_settings_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.nav = NavPage::Settings;
        self.settings_tab = tab;
        cx.notify();
    }
}
