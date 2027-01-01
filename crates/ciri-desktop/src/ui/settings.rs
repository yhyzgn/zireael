use gpui::{Context, FontWeight, div, img, prelude::*, px};
use ciri_access::FixedPasswordHash;
use liora_components::{Divider, Image, ImageFit, ImageRadius, Preview};
use liora_core::{Config, ThemeMode};
use liora_icons::Icon;
use liora_icons_lucide::IconName;

use crate::brand_icon::brand_icon_render_image;

use crate::diagnostics::{clear_logs, export_diagnostics_report, logs_dir, recent_log_count};
use crate::engine::ConnectTarget;
use crate::storage::{clear_portal_token, revoke_all_grants, revoke_single_grant, set_global_pause};

use super::widgets::{
    BtnKind, BtnSize, bento_card, inset_panel, zr_button, zr_button_loading, meta_pill,
    page_header, segmented_bar, setting_row,
};
use super::{ZireaelApp, QualityPreset, SettingsTab};

impl ZireaelApp {
    pub(super) fn render_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Config>().theme.clone();
        let active_tab = if self.settings_tab == SettingsTab::Developer && !self.dev_mode_unlocked {
            SettingsTab::General
        } else {
            self.settings_tab
        };
        let body = match active_tab {
            SettingsTab::General => self.render_settings_general(cx).into_any_element(),
            SettingsTab::Display => self.render_settings_display(cx).into_any_element(),
            SettingsTab::Security => self.render_settings_security(cx).into_any_element(),
            SettingsTab::Network => self.render_settings_network(cx).into_any_element(),
            SettingsTab::About => self.render_settings_about(cx).into_any_element(),
            SettingsTab::Developer => self.render_settings_developer(cx).into_any_element(),
        };

        let mut tab_items = vec![
            (SettingsTab::General, "常规".into()),
            (SettingsTab::Display, "显示与控制".into()),
            (SettingsTab::Security, "安全与权限".into()),
            (SettingsTab::Network, "网络".into()),
            (SettingsTab::About, "关于".into()),
        ];
        if self.dev_mode_unlocked {
            tab_items.push((SettingsTab::Developer, "开发者".into()));
        }

        let weak = cx.entity().downgrade();
        let tabs = segmented_bar(
            "settings-tab",
            &theme,
            tab_items,
            active_tab,
            move |tab, _w, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.settings_tab = tab;
                    cx.notify();
                });
            },
        );

        div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(18.0))
            .child(page_header(
                &theme,
                "设置中心",
                "按常规、显示控制、安全权限与网络分类管理各项配置",
                None,
            ))
            .child(div().flex().items_center().child(tabs))
            .child(body)
    }

    fn render_settings_network(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Config>().theme.clone();
        let server_card = bento_card(&theme)
            .gap(px(16.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.neutral.text_1)
                                    .child("自建服务器配置"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.neutral.text_3)
                                    .child("配置用于设备识别码连接与在线状态检测的自建中继服务器"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.0))
                            .child(zr_button(
                                "net-export-code",
                                &theme,
                                BtnKind::Secondary,
                                BtnSize::Compact,
                                Some(IconName::Copy),
                                "导出配置码",
                                cx.listener(|this, _ev, _w, cx| {
                                    this.export_server_config_to_clipboard(cx);
                                }),
                            ))
                            .child(zr_button(
                                "net-import-json",
                                &theme,
                                BtnKind::Secondary,
                                BtnSize::Compact,
                                Some(IconName::Clipboard),
                                "导入配置",
                                cx.listener(|this, _ev, _w, cx| {
                                    this.import_from_clipboard(cx);
                                }),
                            ))
                            .child(zr_button(
                                "net-qr-show",
                                &theme,
                                BtnKind::Secondary,
                                BtnSize::Compact,
                                Some(IconName::QrCode),
                                "二维码",
                                cx.listener(|this, _ev, _w, cx| {
                                    this.open_qr_show_server_config(cx);
                                }),
                            ))
                            .child(zr_button(
                                "net-qr-scan",
                                &theme,
                                BtnKind::Secondary,
                                BtnSize::Compact,
                                Some(IconName::ScanQrCode),
                                "识别二维码",
                                cx.listener(|this, _ev, _w, cx| {
                                    this.open_qr_scan(
                                        crate::qr_share::QrShareKind::ServerConfig,
                                        cx,
                                    );
                                }),
                            )),
                    ),
            )
            .child(Divider::new())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(16.0))
                    .w_full()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.neutral.text_2)
                                    .child("信令服务器地址"),
                            )
                            .child(self.server_addr_input.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.neutral.text_2)
                                    .child("中继服务器地址"),
                            )
                            .child(self.relay_addr_input.clone()),
                    ),
            )
            .child({
                let live_server_addr = self.server_addr_input.read(cx).value();
                let live_relay_addr = self.relay_addr_input.read(cx).value();
                let live_server_key = self.server_key_input.read(cx).value();
                let warn_public_no_key = live_server_key.trim().is_empty()
                    && (crate::storage::is_public_server_addr(&live_server_addr)
                        || crate::storage::is_public_server_addr(&live_relay_addr));
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .w_full()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .w_full()
                            .min_w_0()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.neutral.text_2)
                                    .child("服务器访问密钥（公网必填）"),
                            )
                            .child(self.server_key_input.clone()),
                    )
                    .when(warn_public_no_key, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .px(px(12.0))
                                .py(px(8.0))
                                .rounded(px(8.0))
                                .bg(theme.warning.light_9)
                                .border_1()
                                .border_color(theme.warning.base.opacity(0.35))
                                .child(
                                    Icon::new(IconName::Shield)
                                        .size_units(14.0)
                                        .color(theme.warning.base),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_xs()
                                        .text_color(theme.warning.base)
                                        .child("检测到非局域网服务器地址但未填写访问密钥：服务端默认要求配置 ZR_RELAY_KEY，公网切勿留空以免中继带宽被他人滥用。"),
                                ),
                        )
                    })
            })
            .child(Divider::new())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(zr_button(
                        "net-save",
                        &theme,
                        BtnKind::Primary,
                        BtnSize::Regular,
                        Some(IconName::Check),
                        "保存网络配置",
                        cx.listener(|this, _ev, _w, cx| {
                            this.save_network_settings(cx);
                        }),
                    ))
                    .child(zr_button_loading(
                        "net-test",
                        &theme,
                        BtnKind::Secondary,
                        BtnSize::Regular,
                        Some(IconName::Wifi),
                        if self.diag_running {
                            "测试中..."
                        } else {
                            "测试连通性"
                        },
                        self.diag_running,
                        cx.listener(|this, _ev, _w, cx| {
                            this.run_server_diag(cx);
                        }),
                    )),
            );

        let lan_card = bento_card(&theme)
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .pb(px(8.0))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.neutral.text_1)
                            .child("局域网设备发现"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.neutral.text_3)
                            .child("独立控制局域网发现与同网段 Happy-Eyeballs 自动直连加速（UDP :21198）"),
                    ),
            )
            .child(Divider::new())
            .child(setting_row(
                &theme,
                IconName::Zap,
                "优先 P2P 点对点直连（中继仅作信令）",
                "仅用机器识别码连接；经服务器交换地址后优先两端直连（0跳、不占中继带宽），遇严格 NAT 自动回落中继",
                self.sw_auto_lan_direct.clone(),
            ))
            .child(Divider::new())
            .child(setting_row(
                &theme,
                IconName::Wifi,
                "主动发现局域网设备",
                "打开「设备列表 → 局域网」或点击刷新时，向同网段广播探测在线的飞燕设备",
                self.sw_lan_discovery.clone(),
            ))
            .child(Divider::new())
            .child(setting_row(
                &theme,
                IconName::Network,
                "允许被局域网发现（被动响应）",
                "开启被控服务时响应同网段探测；关闭后本机在局域网隐身，仅经服务器连接",
                self.sw_lan_discoverable.clone(),
            ));

        let mcp_card = bento_card(&theme)
            .gap(px(10.0))
            .child(setting_row(
                &theme,
                IconName::Terminal,
                "AI 代理接入（MCP Stdio 网关）",
                "提供只读巡检、设备列表脱敏查询与一键熔断暂停工具（JSON-RPC 2.0）",
                zr_button(
                    "net-copy-mcp",
                    &theme,
                    BtnKind::Secondary,
                    BtnSize::Compact,
                    Some(IconName::Copy),
                    "复制启动命令",
                    cx.listener(|this, _ev, _w, cx| {
                        this.copy_text("MCP 启动命令", "zireael-cli mcp".into(), cx);
                    }),
                ),
            ))
            .child(
                inset_panel(&theme).px(px(12.0)).py(px(8.0)).child(
                    div()
                        .text_xs()
                        .font_family("monospace")
                        .text_color(theme.neutral.text_2)
                        .child("zireael-cli mcp"),
                ),
            );

        div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(16.0))
            .child(server_card)
            .child(lan_card)
            .child(mcp_card)
    }

    fn render_settings_security(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Config>().theme.clone();
        let paused = self.status.as_ref().is_some_and(|s| s.global_paused);
        let grants = self
            .status
            .as_ref()
            .map_or_else(Vec::new, |s| s.grants.clone());
        let fixed_is_set = self.settings.fixed_password_hash.is_some();

        let mut fixed_actions = div().flex().items_center().gap(px(8.0)).child(zr_button(
            "sec-save-fixed",
            &theme,
            BtnKind::Primary,
            BtnSize::Compact,
            None,
            "保存密码",
            cx.listener(|this, _ev, _w, cx| {
                let pw = this.fixed_pw_input.read(cx).value().trim().to_owned();
                match FixedPasswordHash::from_plaintext(&pw) {
                    Ok(hash) => {
                        this.settings.fixed_password_hash = Some(hash);
                        this.settings.fixed_password_enabled = true;
                        this.fixed_pw_input
                            .update(cx, |input, cx| input.set_value("", cx));
                        this.sw_enable_fixed
                            .update(cx, |sw, cx| sw.set_checked(true, cx));
                        this.persist_settings_and_sync(cx);
                        this.notify_success("固定密码已设置并启用", cx);
                    }
                    Err(err) => {
                        this.notify_error(err, cx);
                    }
                }
            }),
        ));
        if fixed_is_set {
            fixed_actions = fixed_actions.child(zr_button(
                "sec-clear-fixed",
                &theme,
                BtnKind::DangerSoft,
                BtnSize::Compact,
                None,
                "清除",
                cx.listener(|this, _ev, _w, cx| {
                    this.settings.fixed_password_hash = None;
                    this.settings.fixed_password_enabled = false;
                    this.sw_enable_fixed
                        .update(cx, |sw, cx| sw.set_checked(false, cx));
                    this.persist_settings_and_sync(cx);
                    this.notify_success("已清除固定密码", cx);
                }),
            ));
        }

        let pw_card = bento_card(&theme)
            .gap(px(4.0))
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.neutral.text_1)
                    .pb(px(6.0))
                    .child("密码认证"),
            )
            .child(setting_row(
                &theme,
                IconName::Key,
                "启用临时随机密码",
                "每次启动自动生成 6 位临时密码，适用于临时协助",
                self.sw_allow_temp.clone(),
            ))
            .child(Divider::new())
            .child(setting_row(
                &theme,
                IconName::RefreshCw,
                "断开连接后自动刷新临时密码",
                "每次远端断开后自动更换新密码",
                self.sw_rotate_temp.clone(),
            ))
            .child(Divider::new())
            .child(setting_row(
                &theme,
                IconName::Lock,
                "启用固定密码（无人值守）",
                if fixed_is_set {
                    "已设置固定密码（本地加盐哈希保存，不存明文）"
                } else {
                    "请先在下方设置至少 6 位固定密码"
                },
                self.sw_enable_fixed.clone(),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .pt(px(6.0))
                    .child(div().flex_1().min_w_0().child(self.fixed_pw_input.clone()))
                    .child(fixed_actions),
            );

        let perm_card = bento_card(&theme)
            .gap(px(4.0))
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.neutral.text_1)
                    .pb(px(6.0))
                    .child("远端会话权限"),
            )
            .child(setting_row(
                &theme,
                IconName::Clipboard,
                "允许远端读取本机剪贴板",
                "关闭后远端无法拉取本机复制的内容",
                self.sw_clip_read.clone(),
            ))
            .child(Divider::new())
            .child(setting_row(
                &theme,
                IconName::Clipboard,
                "允许远端写入本机剪贴板",
                "关闭后远端无法向本机同步剪贴板",
                self.sw_clip_write.clone(),
            ))
            .child(Divider::new())
            .child(setting_row(
                &theme,
                IconName::Upload,
                "允许远端向本机上传文件",
                format!("共享目录：{}", self.settings.shared_dir),
                self.sw_file_upload.clone(),
            ))
            .child(Divider::new())
            .child(setting_row(
                &theme,
                IconName::Download,
                "允许远端从本机下载文件",
                "仅允许读取共享目录内文件，严格拦截越权路径",
                self.sw_file_download.clone(),
            ))
            .child(Divider::new())
            .child(setting_row(
                &theme,
                IconName::Terminal,
                "允许零 SSH 远程终端",
                "允许已授权会话复用加密通道打开本机 Shell（断线或吊销自动终止）",
                self.sw_allow_terminal.clone(),
            ))
            .child(Divider::new())
            .child(setting_row(
                &theme,
                IconName::ArrowLeftRight,
                "允许加密端口转发（仅限本机回环）",
                "默认关闭（Fail-Closed）；开启后仅允许映射本机 127.0.0.1 服务端口",
                self.sw_allow_port_forward.clone(),
            ));

        let mut access_card = bento_card(&theme)
            .gap(px(12.0))
            .child(setting_row(
                &theme,
                IconName::Shield,
                "紧急控制与授权记录",
                if paused {
                    "当前已全局暂停所有远端接入"
                } else {
                    "暂停后将立即断开当前远端会话并拒绝新连接"
                },
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(zr_button(
                        "sec-global-pause",
                        &theme,
                        if paused {
                            BtnKind::Primary
                        } else {
                            BtnKind::WarningSoft
                        },
                        BtnSize::Compact,
                        None,
                        if paused { "恢复接入" } else { "暂停所有接入" },
                        cx.listener(move |this, _ev, _w, cx| {
                            match set_global_pause(!paused) {
                                Ok(()) => {
                                    if !paused {
                                        this.notify_warning("已全局暂停所有远端接入", cx);
                                    } else {
                                        this.notify_success("已恢复远端接入", cx);
                                    }
                                    this.refresh_status(cx);
                                }
                                Err(err) => {
                                    this.notify_error(format!("操作失败: {err}"), cx);
                                }
                            }
                        }),
                    ))
                    .child(zr_button(
                        "sec-revoke-all",
                        &theme,
                        BtnKind::DangerSoft,
                        BtnSize::Compact,
                        None,
                        "撤销全部授权",
                        cx.listener(|this, _ev, _w, cx| {
                            match revoke_all_grants() {
                                Ok(()) => {
                                    this.notify_success("已撤销全部终端授权", cx);
                                    this.refresh_status(cx);
                                }
                                Err(err) => {
                                    this.notify_error(format!("撤销失败: {err}"), cx);
                                }
                            }
                        }),
                    )),
            ));

        if !grants.is_empty() {
            let mut grant_list = div().flex().flex_col().gap(px(6.0)).w_full();
            for (idx, g) in grants.iter().take(6).enumerate() {
                let gid = g.grant_id.clone();
                let short_fp: String = g.controller_fp.chars().take(12).collect();
                grant_list = grant_list.child(
                    inset_panel(&theme)
                        .py(px(8.0))
                        .px(px(12.0))
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.neutral.text_1)
                                .child(format!(
                                    "终端 {short_fp}... · {}",
                                    if g.is_active { "有效" } else { "已撤销" }
                                )),
                        )
                        .child(if g.is_active {
                            zr_button(
                                ("sec-revoke-one", idx),
                                &theme,
                                BtnKind::DangerSoft,
                                BtnSize::Compact,
                                None,
                                "撤销",
                                cx.listener(move |this, _ev, _w, cx| {
                                    match revoke_single_grant(&gid) {
                                        Ok(()) => {
                                            this.notify_success("已撤销该终端授权", cx);
                                            this.refresh_status(cx);
                                        }
                                        Err(err) => {
                                            this.notify_error(format!("撤销失败: {err}"), cx);
                                        }
                                    }
                                }),
                            )
                            .into_any_element()
                        } else {
                            meta_pill("已撤销", theme.neutral.hover, theme.neutral.text_3)
                                .into_any_element()
                        }),
                );
            }
            access_card = access_card.child(grant_list);
        }

        let lock_card = bento_card(&theme)
            .gap(px(4.0))
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.neutral.text_1)
                    .pb(px(6.0))
                    .child("锁屏与远程解锁"),
            )
            .child(setting_row(
                &theme,
                IconName::Lock,
                "断开连接后自动锁屏",
                "远端会话结束或被撤销后立即锁定本机桌面，防止无人值守后屏幕裸露",
                self.sw_lock_on_disconnect.clone(),
            ))
            .child(Divider::new())
            .child(setting_row(
                &theme,
                IconName::KeyRound,
                "允许主控端远程锁屏与解锁",
                "允许已鉴权的主控端在控制中心执行远程锁屏及发送系统解锁指令",
                self.sw_allow_remote_unlock.clone(),
            ));

        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .w_full()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(16.0))
                    .w_full()
                    .items_stretch()
                    .child(div().flex().flex_1().min_w_0().child(pw_card))
                    .child(div().flex().flex_1().min_w_0().child(perm_card)),
            )
            .child(lock_card)
            .child(access_card)
    }

    fn render_settings_general(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Config>().theme.clone();
        let weak_theme = cx.entity().downgrade();
        let theme_bar = segmented_bar(
            "gen-theme",
            &theme,
            vec![
                (ThemeMode::System, "跟随系统".into()),
                (ThemeMode::Light, "浅色".into()),
                (ThemeMode::Dark, "深色".into()),
            ],
            self.theme_mode,
            move |mode, window, cx| {
                let _ = weak_theme.update(cx, |this, cx| {
                    this.set_theme_mode(mode, window, cx);
                });
            },
        );

        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .w_full()
            .child(
                bento_card(&theme)
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.neutral.text_1)
                            .pb(px(6.0))
                            .child("外观"),
                    )
                    .child(setting_row(
                        &theme,
                        IconName::Sun,
                        "界面主题",
                        "支持跟随系统自动切换、浅色或深色外观",
                        theme_bar,
                    )),
            )
            .child(
                bento_card(&theme)
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.neutral.text_1)
                            .pb(px(6.0))
                            .child("启动与系统托盘"),
                    )
                    .child(setting_row(
                        &theme,
                        IconName::Power,
                        "启动时自动开启被控服务",
                        "打开飞燕后立即上线，无需手动点击开启允许连接",
                        self.sw_auto_start_host.clone(),
                    ))
                    .child(Divider::new())
                    .child(setting_row(
                        &theme,
                        IconName::PanelBottom,
                        "系统托盘常驻",
                        "关闭主窗口时最小化到系统托盘后台运行，保持无人值守被控在线",
                        self.sw_tray_resident.clone(),
                    ))
                    .child(Divider::new())
                    .child(setting_row(
                        &theme,
                        IconName::Rocket,
                        "开机自动启动",
                        "系统登录后自动静默启动到系统托盘（Linux XDG / Windows 注册表 / macOS LaunchAgents）",
                        self.sw_auto_start_login.clone(),
                    )),
            )
            .child(
                bento_card(&theme)
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.neutral.text_1)
                                    .child("配置中心同步（剪贴板 / 二维码）"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.neutral.text_3)
                                    .child("将外观、画质、隐私与安全偏好打包为内置 zrp1 配置码或二维码，跨设备一键同步（不含本机识别码与密码）"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.0))
                            .child(zr_button(
                                "gen-prefs-export",
                                &theme,
                                BtnKind::Secondary,
                                BtnSize::Compact,
                                Some(IconName::Copy),
                                "导出配置码",
                                cx.listener(|this, _ev, _w, cx| {
                                    this.export_preferences_to_clipboard(cx);
                                }),
                            ))
                            .child(zr_button(
                                "gen-prefs-import",
                                &theme,
                                BtnKind::Secondary,
                                BtnSize::Compact,
                                Some(IconName::Clipboard),
                                "剪贴板导入",
                                cx.listener(|this, _ev, window, cx| {
                                    this.import_preferences_from_clipboard(window, cx);
                                }),
                            ))
                            .child(zr_button(
                                "gen-prefs-qr-show",
                                &theme,
                                BtnKind::Secondary,
                                BtnSize::Compact,
                                Some(IconName::QrCode),
                                "生成二维码",
                                cx.listener(|this, _ev, _w, cx| {
                                    this.open_qr_show_preferences(cx);
                                }),
                            ))
                            .child(zr_button(
                                "gen-prefs-qr-scan",
                                &theme,
                                BtnKind::Primary,
                                BtnSize::Compact,
                                Some(IconName::ScanQrCode),
                                "识别二维码",
                                cx.listener(|this, _ev, _w, cx| {
                                    this.open_qr_scan(
                                        crate::qr_share::QrShareKind::PreferencesConfig,
                                        cx,
                                    );
                                }),
                            )),
                    ),
            )
            .child(
                bento_card(&theme)
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.neutral.text_1)
                            .pb(px(6.0))
                            .child("配置重置"),
                    )
                    .child(setting_row(
                        &theme,
                        IconName::RefreshCw,
                        "恢复推荐默认配置",
                        "一键将画质、隐私、托盘与安全开关恢复为推荐默认值（保留识别码、服务器与固定密码）",
                        zr_button(
                            "gen-reset-defaults",
                            &theme,
                            BtnKind::Secondary,
                            BtnSize::Compact,
                            Some(IconName::RefreshCw),
                            "恢复默认",
                            cx.listener(|this, _ev, window, cx| {
                                this.reset_to_recommended_defaults(window, cx);
                            }),
                        ),
                    )),
            )
    }

    fn render_settings_display(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Config>().theme.clone();
        let weak_q = cx.entity().downgrade();
        let quality_bar = segmented_bar(
            "gen-quality",
            &theme,
            vec![
                (QualityPreset::Fast720, "720p 流畅".into()),
                (QualityPreset::Balanced900, "900p 均衡".into()),
                (QualityPreset::Sharp1080, "1080p 高清".into()),
                (QualityPreset::Exact4K, "4K 无损".into()),
            ],
            self.quality_preset,
            move |preset, _w, cx| {
                let _ = weak_q.update(cx, |this, cx| {
                    this.quality_preset = preset;
                    this.settings.default_quality = preset.index();
                    this.persist_settings_and_sync(cx);
                    this.notify_info(format!("默认画质已设为「{}」", preset.label()), cx);
                });
            },
        );

        let cur_mode = match self.settings.default_media_mode.as_str() {
            "motion" => ciri_media::MediaMode::Motion,
            "exact" => ciri_media::MediaMode::Exact,
            _ => ciri_media::MediaMode::Auto,
        };
        let weak_mode = cx.entity().downgrade();
        let mode_bar = segmented_bar(
            "gen-media-mode",
            &theme,
            vec![
                (ciri_media::MediaMode::Auto, "智能清晰".into()),
                (ciri_media::MediaMode::Motion, "极速流畅".into()),
                (ciri_media::MediaMode::Exact, "4K 无损".into()),
            ],
            cur_mode,
            move |mode, _w, cx| {
                let _ = weak_mode.update(cx, |this, cx| {
                    this.media_mode = mode;
                    this.settings.default_media_mode = match mode {
                        ciri_media::MediaMode::Auto => "auto",
                        ciri_media::MediaMode::Motion => "motion",
                        ciri_media::MediaMode::Exact => "exact",
                    }
                    .into();
                    this.persist_settings_and_sync(cx);
                    this.notify_info("已更新默认传输模式", cx);
                });
            },
        );

        let cur_fit = if self.settings.default_fit_mode == "actual" {
            crate::viewport::FitMode::Actual
        } else {
            crate::viewport::FitMode::Fit
        };
        let weak_fit = cx.entity().downgrade();
        let fit_bar = segmented_bar(
            "gen-fit-mode",
            &theme,
            vec![
                (crate::viewport::FitMode::Fit, "适应窗口".into()),
                (crate::viewport::FitMode::Actual, "1:1 原始像素".into()),
            ],
            cur_fit,
            move |mode, _w, cx| {
                let _ = weak_fit.update(cx, |this, cx| {
                    this.fit_mode = mode;
                    this.settings.default_fit_mode = match mode {
                        crate::viewport::FitMode::Fit => "fit",
                        crate::viewport::FitMode::Actual => "actual",
                    }
                    .into();
                    this.persist_settings_and_sync(cx);
                    this.notify_info("已更新默认画面缩放方式", cx);
                });
            },
        );

        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .w_full()
            .child(
                bento_card(&theme)
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.neutral.text_1)
                            .pb(px(6.0))
                            .child("画面与传输"),
                    )
                    .child(setting_row(
                        &theme,
                        IconName::Monitor,
                        "默认画质",
                        "建立远程桌面连接时的默认清晰度档位（4K 屏推荐 900p / 1080p / 4K 无损）",
                        quality_bar,
                    ))
                    .child(Divider::new())
                    .child(setting_row(
                        &theme,
                        IconName::Zap,
                        "默认传输模式",
                        "智能清晰：拖动流畅、停手自动恢复 4K 无损；4K 无损：全程像素无损",
                        mode_bar,
                    ))
                    .child(Divider::new())
                    .child(setting_row(
                        &theme,
                        IconName::Maximize2,
                        "默认缩放方式",
                        "适应窗口自动缩放完整桌面；1:1 按原始像素展示并支持边缘漫游",
                        fit_bar,
                    )),
            )
            .child({
                let cur_style = match self.settings.privacy_style.as_str() {
                    "wallpaper" => 1u8,
                    "dpms" => 2u8,
                    _ => 0u8,
                };
                let weak_style = cx.entity().downgrade();
                let style_bar = segmented_bar(
                    "disp-privacy-style",
                    &theme,
                    vec![
                        (0u8, "内置隐私幕布".into()),
                        (1u8, "自定义壁纸".into()),
                        (2u8, "物理息屏 (DPMS)".into()),
                    ],
                    cur_style,
                    move |val, _w, cx| {
                        let _ = weak_style.update(cx, |this, cx| {
                            this.settings.privacy_style = match val {
                                1 => "wallpaper",
                                2 => "dpms",
                                _ => "builtin",
                            }
                            .into();
                            this.persist_settings_and_sync(cx);
                            this.notify_info(
                                match val {
                                    1 => "隐私模式已切换为「自定义壁纸」",
                                    2 => "隐私模式已切换为「物理息屏 (DPMS)」",
                                    _ => "隐私模式已切换为「内置隐私幕布」",
                                },
                                cx,
                            );
                        });
                    },
                );

                let mut card = bento_card(&theme)
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.neutral.text_1)
                            .pb(px(6.0))
                            .child("被控体验与隐私显示"),
                    )
                    .child(setting_row(
                        &theme,
                        IconName::EyeOff,
                        "被控时自动开启隐私模式",
                        "远端接入时自动遮罩本机屏幕，断开后自动恢复（Wayland 下幕布会覆盖合成输出，需物理息屏可选 DPMS）",
                        self.sw_privacy_on_connect.clone(),
                    ))
                    .child(Divider::new())
                    .child(setting_row(
                        &theme,
                        IconName::Image,
                        "隐私遮罩样式",
                        "选择内置护眼幕布、自定义全屏壁纸，或系统物理息屏（Linux DPMS / Windows / macOS）",
                        style_bar,
                    ));

                if cur_style != 2 {
                    let cur_unlock = match self.settings.privacy_unlock_mode.as_str() {
                        "fixed_password" => 1u8,
                        "custom_pin" => 2u8,
                        _ => 0u8,
                    };
                    let has_pin = self.settings.privacy_pin_hash.is_some();
                    let weak_unlock = cx.entity().downgrade();
                    let unlock_bar = segmented_bar(
                        "disp-privacy-unlock",
                        &theme,
                        vec![
                            (0u8, "Esc 快捷键".into()),
                            (1u8, "固定密码".into()),
                            (2u8, "独立解锁密码".into()),
                        ],
                        cur_unlock,
                        move |val, _w, cx| {
                            let _ = weak_unlock.update(cx, |this, cx| {
                                if val == 1 && this.settings.fixed_password_hash.is_none() {
                                    this.notify_warning(
                                        "请先在「安全与权限」中设置固定密码后再选用此解锁方式",
                                        cx,
                                    );
                                    return;
                                }
                                this.settings.privacy_unlock_mode = match val {
                                    1 => "fixed_password",
                                    2 => "custom_pin",
                                    _ => "shortcut",
                                }
                                .into();
                                this.persist_settings_and_sync(cx);
                                if val == 2 && this.settings.privacy_pin_hash.is_none() {
                                    this.notify_info("请在下方设置独立隐私解锁密码（至少 4 位）", cx);
                                } else {
                                    this.notify_success(
                                        match val {
                                            1 => "隐私幕布本地解锁方式已设为「固定密码」",
                                            2 => "隐私幕布本地解锁方式已设为「独立解锁密码」",
                                            _ => "隐私幕布本地解锁方式已设为「Esc 快捷键」",
                                        },
                                        cx,
                                    );
                                }
                            });
                        },
                    );

                    card = card
                        .child(Divider::new())
                        .child(setting_row(
                            &theme,
                            IconName::Monitor,
                            "多屏幕统一显示隐私幕布",
                            "开启后在所有已连接显示器上同步展开全屏隐私幕布 / 壁纸",
                            self.sw_privacy_all_monitors.clone(),
                        ))
                        .child(Divider::new())
                        .child(setting_row(
                            &theme,
                            IconName::KeyRound,
                            "隐私幕布本地解锁方式",
                            "防止旁观者直接关闭幕布；远端断开连接后始终会自动恢复桌面",
                            unlock_bar,
                        ))
                        .child(
                            inset_panel(&theme)
                                .mt(px(6.0))
                                .gap(px(10.0))
                                .when(cur_unlock == 2, |col| {
                                    col.child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(6.0))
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
                                                            .child("独立隐私解锁密码"),
                                                    )
                                                    .child(if has_pin {
                                                        meta_pill(
                                                            "已设置",
                                                            theme.success.light_9,
                                                            theme.success.base,
                                                        )
                                                    } else {
                                                        meta_pill(
                                                            "未设置",
                                                            theme.warning.light_9,
                                                            theme.warning.base,
                                                        )
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(8.0))
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .child(self.privacy_pin_input.clone()),
                                                    )
                                                    .child(zr_button(
                                                        "disp-save-privacy-pin",
                                                        &theme,
                                                        BtnKind::Primary,
                                                        BtnSize::Compact,
                                                        Some(IconName::KeyRound),
                                                        "保存密码",
                                                        cx.listener(|this, _ev, _w, cx| {
                                                            this.save_privacy_pin(cx);
                                                        }),
                                                    )),
                                            ),
                                    )
                                })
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
                                                .child("幕布提示文案"),
                                        )
                                        .child(self.privacy_text_input.clone()),
                                )
                                .when(cur_style == 1, |col| {
                                    let active_wp = self.settings.privacy_wallpaper_path.clone();
                                    let saved = self.saved_wallpapers.clone();
                                    let saved_count = saved.len();
                                    let mut gallery = div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap(px(12.0))
                                        .w_full();

                                    for (idx, wp_path) in saved.into_iter().enumerate() {
                                        let wp_str = wp_path.to_string_lossy().into_owned();
                                        let is_selected = wp_str == active_wp;
                                        let sel_path = wp_path.clone();
                                        let preview_path = wp_path.clone();
                                        let del_path = wp_path.clone();
                                        let ring_col = if is_selected {
                                            theme.primary.base
                                        } else {
                                            theme.neutral.border
                                        };
                                        let del_hover = theme.danger.base;
                                        let primary_bg = theme.primary.base;

                                        gallery = gallery.child(
                                            div()
                                                .id(("wp-thumb", idx))
                                                .relative()
                                                .w(px(148.0))
                                                .h(px(92.0))
                                                .rounded(px(10.0))
                                                .overflow_hidden()
                                                .border_2()
                                                .border_color(ring_col)
                                                .shadow_sm()
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _ev, _w, cx| {
                                                    this.select_saved_wallpaper(
                                                        sel_path.clone(),
                                                        cx,
                                                    );
                                                }))
                                                .child(
                                                    Image::local(wp_path)
                                                        .size(px(148.0), px(92.0))
                                                        .fit(ImageFit::Cover)
                                                        .radius(ImageRadius::None)
                                                        .bordered(false),
                                                )
                                                .when(is_selected, |tile| {
                                                    tile.child(
                                                        div()
                                                            .absolute()
                                                            .top(px(6.0))
                                                            .left(px(6.0))
                                                            .w(px(20.0))
                                                            .h(px(20.0))
                                                            .rounded_full()
                                                            .bg(primary_bg)
                                                            .shadow_sm()
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .child(
                                                                liora_icons::Icon::new(
                                                                    IconName::Check,
                                                                )
                                                                .size_units(12.0)
                                                                .color(gpui::white().into()),
                                                            ),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .absolute()
                                                        .bottom(px(6.0))
                                                        .right(px(6.0))
                                                        .on_mouse_down(
                                                            gpui::MouseButton::Left,
                                                            |_ev, _w, cx| cx.stop_propagation(),
                                                        )
                                                        .child(
                                                            Preview::local(preview_path)
                                                                .hover_effect(false)
                                                                .child(
                                                                    div()
                                                                        .id(("wp-zoom", idx))
                                                                        .w(px(22.0))
                                                                        .h(px(22.0))
                                                                        .rounded_full()
                                                                        .bg(gpui::rgba(0x0F172AB8))
                                                                        .hover(move |s| {
                                                                            s.bg(primary_bg)
                                                                        })
                                                                        .flex()
                                                                        .items_center()
                                                                        .justify_center()
                                                                        .cursor_pointer()
                                                                        .child(
                                                                            liora_icons::Icon::new(
                                                                                IconName::Maximize2,
                                                                            )
                                                                            .size_units(11.0)
                                                                            .color(
                                                                                gpui::white().into(),
                                                                            ),
                                                                        ),
                                                                ),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .id(("wp-del", idx))
                                                        .absolute()
                                                        .top(px(6.0))
                                                        .right(px(6.0))
                                                        .w(px(20.0))
                                                        .h(px(20.0))
                                                        .rounded_full()
                                                        .bg(gpui::rgba(0x0F172AA8))
                                                        .hover(move |s| s.bg(del_hover))
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .cursor_pointer()
                                                        .on_mouse_down(
                                                            gpui::MouseButton::Left,
                                                            |_ev, _w, cx| cx.stop_propagation(),
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _ev, _w, cx| {
                                                                cx.stop_propagation();
                                                                this.remove_saved_wallpaper(
                                                                    del_path.clone(),
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .child(
                                                            liora_icons::Icon::new(IconName::X)
                                                                .size_units(11.0)
                                                                .color(gpui::white().into()),
                                                        ),
                                                ),
                                        );
                                    }

                                    // macOS-style "+ 添加图片" tile right inside the wallpaper grid
                                    let add_bg = theme.neutral.card;
                                    let add_hover = theme.neutral.hover;
                                    let add_border = theme.neutral.border;
                                    let add_fg = theme.neutral.text_2;
                                    gallery = gallery.child(
                                        div()
                                            .id("disp-pick-wallpaper")
                                            .w(px(148.0))
                                            .h(px(92.0))
                                            .rounded(px(10.0))
                                            .bg(add_bg)
                                            .border_1()
                                            .border_color(add_border)
                                            .hover(move |s| s.bg(add_hover))
                                            .cursor_pointer()
                                            .flex()
                                            .flex_col()
                                            .items_center()
                                            .justify_center()
                                            .gap(px(6.0))
                                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                                this.pick_privacy_wallpaper(cx);
                                            }))
                                            .child(
                                                liora_icons::Icon::new(IconName::Plus)
                                                    .size_units(20.0)
                                                    .color(add_fg),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(add_fg)
                                                    .child("添加本地图片"),
                                            ),
                                    );

                                    col.child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(8.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(8.0))
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(theme.neutral.text_2)
                                                            .child(format!(
                                                                "最近使用壁纸（已自动备份 {saved_count} 张）"
                                                            )),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.0))
                                                            .text_color(theme.neutral.text_3)
                                                            .child("点击缩略图切换 · 原图删除不受影响"),
                                                    ),
                                            )
                                            .child(gallery),
                                    )
                                })
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(zr_button(
                                            "disp-save-privacy",
                                            &theme,
                                            BtnKind::Primary,
                                            BtnSize::Compact,
                                            Some(IconName::Check),
                                            "保存幕布配置",
                                            cx.listener(|this, _ev, _w, cx| {
                                                this.save_privacy_visual_settings(cx);
                                            }),
                                        ))
                                        .child(zr_button(
                                            "disp-preview-privacy",
                                            &theme,
                                            BtnKind::Secondary,
                                            BtnSize::Compact,
                                            Some(IconName::Eye),
                                            "多屏预览幕布",
                                            cx.listener(|this, _ev, _w, cx| {
                                                this.save_privacy_visual_settings(cx);
                                                let spec = this.current_privacy_spec(true);
                                                crate::privacy_curtain::show_privacy_curtain(
                                                    spec, cx,
                                                );
                                            }),
                                        )),
                                ),
                        );
                }

                card.child(Divider::new())
                    .child(setting_row(
                        &theme,
                        IconName::VolumeX,
                        "被控时静音本机扬声器",
                        "远端接入时自动静音本机音频输出，会话结束后自动恢复",
                        self.sw_mute_on_connect.clone(),
                    ))
                    .child(Divider::new())
                    .child(setting_row(
                        &theme,
                        IconName::Shield,
                        "默认仅观看模式",
                        "开启后新接入的远端仅可查看画面，禁止鼠标与键盘操控本机",
                        self.sw_view_only_default.clone(),
                    ))
            })
    }

    fn render_settings_about(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Config>().theme.clone();
        let desktop_env = self
            .status
            .as_ref()
            .map_or_else(|| "-".into(), |s| format!("{} / {}", s.desktop, s.session_type));
        let build_kind = if cfg!(debug_assertions) {
            "Debug"
        } else {
            "Release"
        };
        let env_summary = format!(
            "Zireael v{} ({build_kind}) | OS: {} ({}) | Desktop: {desktop_env}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH
        );

        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .w_full()
            .child(
                bento_card(&theme)
                    .gap(px(14.0))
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
                                    .gap(px(12.0))
                                    .child(
                                        img(brand_icon_render_image())
                                            .w(px(40.0))
                                            .h(px(40.0))
                                            .flex_shrink_0(),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .text_base()
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(theme.neutral.text_1)
                                                    .child("飞燕远程桌面 · Zireael (/zɪˈreɪ.ɛl/)"),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.neutral.text_3)
                                                    .child("独立开源纯 Rust 远程桌面 · 端到端加密 · 原生 GPUI 渲染"),
                                            ),
                                    ),
                            )
                            .child(zr_button(
                                "about-version-tap",
                                &theme,
                                BtnKind::PrimarySoft,
                                BtnSize::Compact,
                                None,
                                format!("v{} ({build_kind})", env!("CARGO_PKG_VERSION")),
                                cx.listener(|this, _ev, _w, cx| {
                                    if this.dev_mode_unlocked {
                                        this.notify_info("开发者选项已开启", cx);
                                        return;
                                    }
                                    this.about_ver_taps = this.about_ver_taps.saturating_add(1);
                                    if this.about_ver_taps >= 5 {
                                        this.dev_mode_unlocked = true;
                                        this.about_ver_taps = 0;
                                        this.notify_success("已解锁「开发者」选项页", cx);
                                    } else {
                                        let left = 5 - this.about_ver_taps;
                                        this.notify_info(
                                            format!("再点击版本号 {left} 次解锁开发者选项"),
                                            cx,
                                        );
                                    }
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.0))
                            .child(meta_pill("Pure Rust", theme.neutral.hover, theme.neutral.text_2))
                            .child(meta_pill(
                                if cfg!(target_os = "windows") {
                                    "GPUI DirectX / Win32"
                                } else if cfg!(target_os = "macos") {
                                    "GPUI Metal / Cocoa"
                                } else {
                                    "GPUI Vulkan / Wayland"
                                },
                                theme.neutral.hover,
                                theme.neutral.text_2,
                            ))
                            .child(meta_pill(
                                "X25519 + ChaCha20-Poly1305",
                                theme.neutral.hover,
                                theme.neutral.text_2,
                            ))
                            .child(meta_pill(
                                "AGPL-3.0-only",
                                theme.primary.light_9,
                                theme.primary.base,
                            )),
                    ),
            )
            .child(
                bento_card(&theme)
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.neutral.text_1)
                            .pb(px(6.0))
                            .child("诊断与问题反馈"),
                    )
                    .child(setting_row(
                        &theme,
                        IconName::FileText,
                        "导出运行诊断日志",
                        "导出已脱敏的系统环境与最近运行日志（绝不包含任何密码与私钥）",
                        zr_button(
                            "about-export-logs",
                            &theme,
                            BtnKind::Primary,
                            BtnSize::Compact,
                            Some(IconName::Download),
                            "导出日志",
                            cx.listener(|this, _ev, _w, cx| {
                                this.export_logs_action(cx);
                            }),
                        ),
                    ))
                    .child(Divider::new())
                    .child(setting_row(
                        &theme,
                        IconName::Copy,
                        "复制系统环境摘要",
                        env_summary.clone(),
                        zr_button(
                            "about-copy-env",
                            &theme,
                            BtnKind::Secondary,
                            BtnSize::Compact,
                            Some(IconName::Copy),
                            "复制",
                            cx.listener(move |this, _ev, _w, cx| {
                                this.copy_text("环境摘要", env_summary.clone(), cx);
                            }),
                        ),
                    )),
            )
            .child(
                bento_card(&theme)
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.neutral.text_1)
                            .child("快捷键与许可"),
                    )
                    .child(
                        inset_panel(&theme)
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.neutral.text_2)
                                    .child("• F11：切换 / 退出全屏模式"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.neutral.text_2)
                                    .child("• 右 Ctrl（单按）：远程独占捕获模式下立即释放键鼠回本机"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.neutral.text_2)
                                    .child("• Esc：收起远程控制中心浮层"),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.neutral.text_3)
                            .child("飞燕 · Zireael 基于 GNU AGPL-3.0-only 开源许可独立维护与发布。"),
                    ),
            )
    }

    fn render_settings_developer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Config>().theme.clone();
        let host_fp = self
            .status
            .as_ref()
            .map_or_else(|| "加载中...".into(), |s| s.host_fp.clone());
        let desktop_env = self
            .status
            .as_ref()
            .map_or_else(|| "-".into(), |s| format!("{} / {}", s.desktop, s.session_type));
        let portal_ok = self
            .status
            .as_ref()
            .is_some_and(|s| s.portal_persist_supported);
        let has_token = self.status.as_ref().is_some_and(|s| s.has_rdp_token);
        let policy_ver = self.status.as_ref().map_or(0, |s| s.policy_version);
        let audit_cnt = self.status.as_ref().map_or(0, |s| s.audit_log_count);
        let log_count = recent_log_count();
        let log_dir_str = logs_dir().display().to_string();
        let fp_copy = host_fp.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .w_full()
            .child(
                bento_card(&theme)
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.neutral.text_1)
                            .pb(px(6.0))
                            .child("运行日志与 Trace 记录"),
                    )
                    .child(setting_row(
                        &theme,
                        IconName::Bug,
                        "开启详细 Trace 日志",
                        format!(
                            "日志目录：{log_dir_str}（自动轮转保留 5 份，内存已缓存 {log_count} 条）"
                        ),
                        self.sw_trace_logging.clone(),
                    ))
                    .child(Divider::new())
                    .child(setting_row(
                        &theme,
                        IconName::FileText,
                        "日志导出与清理",
                        "导出完整脱敏诊断报告（系统环境 + 策略状态 + 最近日志），绝不包含密码或密钥",
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(zr_button(
                                "dev-export-logs",
                                &theme,
                                BtnKind::Primary,
                                BtnSize::Compact,
                                Some(IconName::Download),
                                "导出诊断日志",
                                cx.listener(|this, _ev, _w, cx| {
                                    this.export_logs_action(cx);
                                }),
                            ))
                            .child(zr_button(
                                "dev-clear-logs",
                                &theme,
                                BtnKind::DangerSoft,
                                BtnSize::Compact,
                                Some(IconName::Trash2),
                                "清空日志",
                                cx.listener(|this, _ev, _w, cx| {
                                    match clear_logs() {
                                        Ok(()) => this.notify_success("已清空历史运行日志", cx),
                                        Err(err) => {
                                            this.notify_error(format!("清空失败: {err}"), cx)
                                        }
                                    }
                                    cx.notify();
                                }),
                            )),
                    )),
            )
            .child(
                bento_card(&theme)
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.neutral.text_1)
                            .pb(px(6.0))
                            .child("本机回环调试"),
                    )
                    .child(setting_row(
                        &theme,
                        IconName::Terminal,
                        "本机回环预览联调",
                        "不经过远端主机，直接在本机验证多屏采集、编解码渲染与剪贴板同步",
                        zr_button(
                            "dev-loopback-view",
                            &theme,
                            BtnKind::Primary,
                            BtnSize::Compact,
                            Some(IconName::Play),
                            "本机回环预览",
                            cx.listener(|this, _ev, window, cx| {
                                this.start_viewer(ConnectTarget::LocalLoopback, window, cx);
                            }),
                        ),
                    )),
            )
            .child(
                bento_card(&theme)
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.neutral.text_1)
                            .child("底层标识与系统状态"),
                    )
                    .child(
                        inset_panel(&theme)
                            .py(px(10.0))
                            .px(px(14.0))
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.neutral.text_3)
                                            .child("本机 Ed25519 公钥指纹"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.neutral.text_1)
                                            .child(host_fp),
                                    ),
                            )
                            .child(zr_button(
                                "dev-copy-fp",
                                &theme,
                                BtnKind::Secondary,
                                BtnSize::Compact,
                                Some(IconName::Copy),
                                "复制",
                                cx.listener(move |this, _ev, _w, cx| {
                                    this.copy_text("公钥指纹", fp_copy.clone(), cx);
                                }),
                            )),
                    )
                    .child(setting_row(
                        &theme,
                        IconName::Wrench,
                        format!("桌面环境：{desktop_env}"),
                        format!(
                            "Portal 持久化：{} · 恢复令牌：{} · 策略 v{policy_ver} · 审计 {audit_cnt} 条",
                            if portal_ok { "支持" } else { "不支持" },
                            if has_token { "已保存" } else { "无" }
                        ),
                        zr_button(
                            "dev-clear-portal",
                            &theme,
                            BtnKind::DangerSoft,
                            BtnSize::Compact,
                            None,
                            "清除 Portal 令牌",
                            cx.listener(|this, _ev, _w, cx| {
                                match clear_portal_token() {
                                    Ok(()) => {
                                        this.notify_success("已清除 Wayland Portal 恢复令牌", cx);
                                        this.refresh_status(cx);
                                    }
                                    Err(err) => {
                                        this.notify_error(format!("清除失败: {err}"), cx);
                                    }
                                }
                            }),
                        ),
                    )),
            )
    }

    pub(super) fn export_logs_action(&mut self, cx: &mut Context<Self>) {
        match export_diagnostics_report(&self.settings, self.status.as_ref()) {
            Ok(path) => {
                let path_str = path.display().to_string();
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(path_str.clone()));
                self.notify_success(format!("诊断日志已导出并复制路径：{path_str}"), cx);
            }
            Err(err) => {
                self.notify_error(format!("导出诊断日志失败: {err}"), cx);
            }
        }
    }
}
