use gpui::{Context, FontWeight, Window, div, prelude::*, px};
use ciri_access::format_device_id;
use liora_components::Empty;
use liora_core::Config;
use liora_icons_lucide::IconName;

use crate::diagnostics::log_info;
use crate::engine::ConnectTarget;
use crate::storage::{ConnectionProfile, remove_saved_device, toggle_device_favorite};

use super::widgets::{
    BtnKind, BtnSize, bento_card, icon_badge, zr_button, meta_pill, page_header, segmented_bar,
    status_pill,
};
use super::{DeviceFilter, NavPage, SettingsTab, ZireaelApp};

impl ZireaelApp {
    pub(super) fn render_devices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Config>().theme.clone();
        let all_devices = self
            .status
            .as_ref()
            .map_or_else(Vec::new, |s| s.devices.clone());
        let total = all_devices.len();
        let online_count = all_devices
            .iter()
            .filter(|d| d.is_direct() || self.device_online_state(&d.peer_id) == Some(true))
            .count();
        let lan_count = self.lan_peers.len();

        let filtered: Vec<_> = all_devices
            .into_iter()
            .filter(|d| match self.device_filter {
                DeviceFilter::All => true,
                DeviceFilter::Favorites => d.favorite,
                DeviceFilter::Lan => false,
                DeviceFilter::Online => {
                    d.is_direct() || self.device_online_state(&d.peer_id) == Some(true)
                }
            })
            .collect();

        let show_temp_pw_bar = if self.device_filter == DeviceFilter::Lan {
            !self.lan_peers.is_empty()
        } else {
            filtered.iter().any(|d| d.password.is_empty())
        };

        let lan_tab_label = if lan_count > 0 {
            format!("局域网 ({lan_count})")
        } else {
            "局域网".to_owned()
        };

        let weak = cx.entity().downgrade();
        let filter_bar = segmented_bar(
            "dev-filter",
            &theme,
            vec![
                (DeviceFilter::All, "已保存".into()),
                (DeviceFilter::Favorites, "收藏".into()),
                (DeviceFilter::Lan, lan_tab_label.into()),
                (DeviceFilter::Online, "在线".into()),
            ],
            self.device_filter,
            move |f, _w, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.device_filter = f;
                    if f == DeviceFilter::Lan {
                        this.refresh_lan_discovery(cx);
                    }
                    cx.notify();
                });
            },
        );

        let is_lan_tab = self.device_filter == DeviceFilter::Lan;
        let refresh_btn = zr_button(
            "dev-refresh-online",
            &theme,
            BtnKind::Secondary,
            BtnSize::Compact,
            Some(IconName::RefreshCw),
            if self.online_checking || self.lan_scanning {
                "扫描中..."
            } else if is_lan_tab {
                "扫描局域网"
            } else {
                "刷新状态"
            },
            cx.listener(move |this, _ev, _w, cx| {
                if this.device_filter == DeviceFilter::Lan {
                    if !this.settings.lan_discovery_enabled {
                        this.notify_warning("已在「设置中心 → 网络」关闭主动发现局域网设备", cx);
                        return;
                    }
                    this.refresh_lan_discovery(cx);
                    this.notify_info("正在扫描同网段飞燕设备...", cx);
                    return;
                }
                let has_devices = this
                    .status
                    .as_ref()
                    .is_some_and(|s| !s.devices.is_empty());
                if this.settings.lan_discovery_enabled {
                    this.refresh_lan_discovery(cx);
                }
                if has_devices && this.settings.has_relay_server() {
                    this.refresh_online_status(cx);
                    this.notify_info("正在刷新设备在线状态...", cx);
                } else if !this.settings.lan_discovery_enabled && !has_devices {
                    this.notify_info("暂无需要检测的已保存设备", cx);
                } else if has_devices && !this.settings.has_relay_server() {
                    this.notify_warning("未配置服务器地址，仅刷新局域网发现", cx);
                } else {
                    this.notify_info("正在扫描局域网设备...", cx);
                }
            }),
        );

        let subtitle = if total == 0 && lan_count == 0 {
            "管理已保存的历史远端终端与同网段自动发现设备".to_owned()
        } else {
            format!("已保存 {total} 台历史远端（{online_count} 台在线）· 局域网发现 {lan_count} 台")
        };

        let mut root = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(16.0))
            .child(page_header(&theme, "设备列表", subtitle, None))
            // Unified 32px-aligned toolbar: Filter tabs on left, Refresh action on right
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .w_full()
                    .child(filter_bar)
                    .child(refresh_btn),
            );

        if show_temp_pw_bar {
            root = root.child(
                bento_card(&theme)
                    .py(px(12.0))
                    .px(px(16.0))
                    .flex_row()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.neutral.text_2)
                            .child("临时访问密码"),
                    )
                    .child(div().flex_1().min_w_0().child(self.device_pw_input.clone())),
            );
        }

        if self.device_filter == DeviceFilter::Lan {
            if !self.settings.lan_discovery_enabled {
                return root.child(
                    bento_card(&theme)
                        .py(px(48.0))
                        .items_center()
                        .gap(px(14.0))
                        .child(
                            Empty::new()
                                .description("已关闭主动发现局域网设备（当前不会向同网段发送探测）"),
                        )
                        .child(zr_button(
                            "dev-lan-open-settings",
                            &theme,
                            BtnKind::Primary,
                            BtnSize::Regular,
                            Some(IconName::Settings),
                            "前往网络设置开启",
                            cx.listener(|this, _ev, _w, cx| {
                                this.open_settings_tab(SettingsTab::Network, cx);
                            }),
                        )),
                );
            }
            if self.lan_peers.is_empty() {
                return root.child(
                    bento_card(&theme)
                        .py(px(48.0))
                        .items_center()
                        .gap(px(14.0))
                        .child(Empty::new().description(if self.lan_scanning {
                            "正在扫描同网段在线的飞燕设备..."
                        } else {
                            "暂未发现同网段其他在线飞燕设备（目标机需开启被控并允许被发现）"
                        }))
                        .child(zr_button(
                            "dev-lan-rescan",
                            &theme,
                            BtnKind::Secondary,
                            BtnSize::Regular,
                            Some(IconName::RefreshCw),
                            "重新扫描局域网",
                            cx.listener(|this, _ev, _w, cx| {
                                this.refresh_lan_discovery(cx);
                            }),
                        )),
                );
            }

            let mut lan_col = div().flex().flex_col().gap(px(10.0)).w_full();
            for (idx, peer) in self.lan_peers.iter().enumerate() {
                let direct_addr = peer.direct_addr();
                let peer_id_fmt = if peer.device_id.is_empty() {
                    direct_addr.clone()
                } else {
                    format!("{} · {}", format_device_id(&peer.device_id), direct_addr)
                };
                let profile_ctrl = ConnectionProfile {
                    name: peer.hostname.clone(),
                    peer_id: peer.device_id.clone(),
                    direct: Some(direct_addr.clone()),
                    hbbs: String::new(),
                    relay: String::new(),
                    relay_key: String::new(),
                    password: String::new(),
                    peer_fp: String::new(),
                    favorite: false,
                    last_connected_ms: 0,
                };
                let profile_file = profile_ctrl.clone();
                let card = bento_card(&theme)
                    .id(("lan-card", idx))
                    .py(px(14.0))
                    .px(px(18.0))
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(16.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(14.0))
                            .min_w_0()
                            .child(icon_badge(
                                IconName::Network,
                                theme.info.light_9,
                                theme.info.base,
                                38.0,
                            ))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.neutral.text_1)
                                                    .child(peer.hostname.clone()),
                                            )
                                            .child(status_pill(
                                                "局域网发现",
                                                theme.info.suppl,
                                                theme.info.light_9,
                                                theme.info.base,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.neutral.text_3)
                                            .child(peer_id_fmt),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(zr_button(
                                ("lan-ctrl", idx),
                                &theme,
                                BtnKind::Primary,
                                BtnSize::Compact,
                                Some(IconName::Play),
                                "远程控制",
                                cx.listener(move |this, _ev, window, cx| {
                                    this.connect_saved_device(
                                        profile_ctrl.clone(),
                                        false,
                                        window,
                                        cx,
                                    );
                                }),
                            ))
                            .child(zr_button(
                                ("lan-file", idx),
                                &theme,
                                BtnKind::Secondary,
                                BtnSize::Compact,
                                Some(IconName::Folder),
                                "传文件",
                                cx.listener(move |this, _ev, window, cx| {
                                    this.connect_saved_device(
                                        profile_file.clone(),
                                        true,
                                        window,
                                        cx,
                                    );
                                }),
                            )),
                    );
                lan_col = lan_col.child(card);
            }
            return root.child(lan_col);
        }

        if filtered.is_empty() {
            let owner = cx.entity().downgrade();
            let t_clone = theme.clone();
            let empty = Empty::new()
                .description(if total == 0 {
                    "暂无已保存的历史远端设备；连接成功后会自动保存在这里，或切换至「局域网」扫描同网段设备"
                } else {
                    "当前筛选条件下暂无已保存设备"
                })
                .extra(move |_w, _cx| {
                    if total == 0 {
                        let owner = owner.clone();
                        zr_button(
                            "dev-goto-remote",
                            &t_clone,
                            BtnKind::Primary,
                            BtnSize::Regular,
                            Some(IconName::Monitor),
                            "前往远程控制",
                            move |_ev, _w, cx| {
                                let _ = owner.update(cx, |this, cx| {
                                    this.nav = NavPage::Remote;
                                    cx.notify();
                                });
                            },
                        )
                        .into_any_element()
                    } else {
                        div().into_any_element()
                    }
                });
            return root.child(bento_card(&theme).child(empty));
        }

        let mut list_col = div().flex().flex_col().gap(px(10.0)).w_full();
        for (idx, dev) in filtered.into_iter().enumerate() {
            let key = dev.device_key();
            let is_direct = dev.is_direct();
            let is_fav = dev.favorite;
            let has_pw = !dev.password.is_empty();
            let online = self.device_online_state(&dev.peer_id);

            let presence_pill = if is_direct {
                status_pill(
                    "局域网直连",
                    theme.info.suppl,
                    theme.info.light_9,
                    theme.info.base,
                )
            } else if online == Some(true) {
                status_pill(
                    "在线",
                    theme.success.suppl,
                    theme.success.light_9,
                    theme.success.base,
                )
            } else if online == Some(false) {
                status_pill(
                    "离线",
                    theme.neutral.text_3.opacity(0.6),
                    theme.neutral.hover,
                    theme.neutral.text_3,
                )
            } else {
                status_pill(
                    "未知",
                    theme.neutral.text_3.opacity(0.45),
                    theme.neutral.hover,
                    theme.neutral.text_3,
                )
            };

            let addr_text = if is_direct {
                dev.direct.clone().unwrap_or_default()
            } else {
                format_device_id(&dev.peer_id)
            };

            let dev_conn = dev.clone();
            let dev_file = dev.clone();
            let key_fav = key.clone();
            let key_del = key.clone();
            let dev_name_del = dev.name.clone();
            let is_selected = self.selected_device_key.as_deref() == Some(key.as_str());

            let card = bento_card(&theme)
                .id(("dev-card", idx))
                .py(px(14.0))
                .px(px(18.0))
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(16.0))
                .when(is_selected, |c| c.border_color(theme.primary.base))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(14.0))
                        .min_w_0()
                        .child(icon_badge(
                            if is_direct {
                                IconName::Network
                            } else {
                                IconName::Laptop
                            },
                            if is_direct {
                                theme.info.light_9
                            } else if online == Some(true) {
                                theme.success.light_9
                            } else {
                                theme.neutral.hover
                            },
                            if is_direct {
                                theme.info.base
                            } else if online == Some(true) {
                                theme.success.base
                            } else {
                                theme.neutral.text_3
                            },
                            38.0,
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.neutral.text_1)
                                                .child(dev.name.clone()),
                                        )
                                        .child(presence_pill)
                                        .when(has_pw, |row| {
                                            row.child(meta_pill(
                                                "已存密码",
                                                theme.primary.light_9,
                                                theme.primary.base,
                                            ))
                                        }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.neutral.text_3)
                                        .child(addr_text),
                                ),
                        ),
                )
                // Strictly uniform 30px compact action buttons
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(zr_button(
                            ("dev-connect", idx),
                            &theme,
                            BtnKind::Primary,
                            BtnSize::Compact,
                            Some(IconName::Play),
                            "连接",
                            cx.listener(move |this, _ev, window, cx| {
                                this.connect_saved_device(dev_conn.clone(), false, window, cx);
                            }),
                        ))
                        .child(zr_button(
                            ("dev-files", idx),
                            &theme,
                            BtnKind::Secondary,
                            BtnSize::Compact,
                            Some(IconName::Folder),
                            "传文件",
                            cx.listener(move |this, _ev, window, cx| {
                                this.connect_saved_device(dev_file.clone(), true, window, cx);
                            }),
                        ))
                        .child(zr_button(
                            ("dev-fav", idx),
                            &theme,
                            if is_fav {
                                BtnKind::WarningSoft
                            } else {
                                BtnKind::Secondary
                            },
                            BtnSize::Compact,
                            Some(IconName::Star),
                            if is_fav { "已收藏" } else { "收藏" },
                            cx.listener(move |this, _ev, _w, cx| {
                                if let Ok(now_fav) = toggle_device_favorite(&key_fav) {
                                    this.notify_success(
                                        if now_fav { "已加入收藏" } else { "已取消收藏" },
                                        cx,
                                    );
                                    this.refresh_status(cx);
                                }
                            }),
                        ))
                        .child(zr_button(
                            ("dev-del", idx),
                            &theme,
                            BtnKind::DangerSoft,
                            BtnSize::Compact,
                            Some(IconName::Trash2),
                            "删除",
                            cx.listener(move |this, _ev, _w, cx| {
                                match remove_saved_device(&key_del) {
                                    Ok(true) => {
                                        log_info(
                                            "devices",
                                            &format!("已删除设备 {} ({})", dev_name_del, key_del),
                                        );
                                        if this.selected_device_key.as_deref()
                                            == Some(key_del.as_str())
                                        {
                                            this.selected_device_key = None;
                                        }
                                        if let Some(st) = this.status.as_mut() {
                                            st.devices.retain(|d| {
                                                !d.device_key().eq_ignore_ascii_case(&key_del)
                                            });
                                        }
                                        this.notify_success("已从设备列表移除", cx);
                                        this.refresh_status(cx);
                                    }
                                    Ok(false) => {
                                        this.notify_error("未找到对应设备记录", cx);
                                    }
                                    Err(err) => {
                                        this.notify_error(format!("删除设备失败: {err}"), cx);
                                    }
                                }
                            }),
                        )),
                );

            list_col = list_col.child(card);
        }

        root.child(list_col)
    }

    pub(super) fn connect_saved_device(
        &mut self,
        dev: ConnectionProfile,
        file_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut resolved = dev.resolved_with(&self.settings);
        let fallback_pw = self.device_pw_input.read(cx).value().trim().to_owned();
        if resolved.password.is_empty() && !fallback_pw.is_empty() {
            resolved.password = fallback_pw;
        }
        if resolved.password.is_empty() {
            let target_str = if let Some(d) = resolved.direct.clone().filter(|s| !s.is_empty()) {
                d
            } else {
                format_device_id(&resolved.peer_id)
            };
            self.quick_target_input
                .update(cx, |input, cx| input.set_value(target_str, cx));
            self.quick_name_input
                .update(cx, |input, cx| input.set_value(resolved.name.clone(), cx));
            self.quick_password_input
                .update(cx, |input, cx| input.set_value("", cx));
            self.nav = NavPage::Remote;
            self.notify_info(format!("请输入「{}」的访问密码后连接", resolved.name), cx);
            cx.notify();
            return;
        }
        if file_only {
            self.nav = NavPage::Files;
            self.start_file_channel(ConnectTarget::Profile(resolved), cx);
        } else {
            self.start_viewer(ConnectTarget::Profile(resolved), window, cx);
        }
    }
}
