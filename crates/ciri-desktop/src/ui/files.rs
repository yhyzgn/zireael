use std::path::PathBuf;

use gpui::{Context, FontWeight, div, prelude::*, px};
use liora_components::{Divider, Empty};
use liora_core::Config;
use liora_icons::Icon;
use liora_icons_lucide::IconName;

use crate::engine::EngineCommand;
use crate::transfer::{ensure_dir_exists, list_local_entries};

use super::widgets::{BtnKind, BtnSize, bento_card, zr_button, meta_pill, page_header};
use super::{ZireaelApp, NavPage, SettingsTab};

impl ZireaelApp {
    pub(super) fn refresh_local_files(&mut self) {
        let _ = ensure_dir_exists(&self.local_file_dir);
        self.local_files = list_local_entries(&self.local_file_dir).unwrap_or_default();
    }

    pub(super) fn render_files(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Config>().theme.clone();
        let file_connected = self.file_session.is_some();
        let local_dir_str = self.local_file_dir.display().to_string();
        let remote_dir_str = if self.remote_rel_path.is_empty() {
            "共享根目录".to_owned()
        } else {
            format!("/{}", self.remote_rel_path)
        };
        let upload_allowed = self.settings.allow_file_upload;
        let download_allowed = self.settings.allow_file_download;
        let devices = self
            .status
            .as_ref()
            .map_or_else(Vec::new, |s| s.devices.clone());

        let mut header_actions = div().flex().items_center().gap(px(8.0));
        if file_connected {
            header_actions = header_actions
                .child(zr_button(
                    "ft-refresh-remote",
                    &theme,
                    BtnKind::Secondary,
                    BtnSize::Compact,
                    Some(IconName::RefreshCw),
                    "刷新",
                    cx.listener(|this, _ev, _w, cx| {
                        this.refresh_local_files();
                        if let Some(s) = &this.file_session {
                            s.send(EngineCommand::ListRemoteFiles(this.remote_rel_path.clone()));
                        }
                        this.notify_info("文件列表已刷新", cx);
                    }),
                ))
                .child(zr_button(
                    "ft-disconnect",
                    &theme,
                    BtnKind::DangerSoft,
                    BtnSize::Compact,
                    Some(IconName::X),
                    "断开连接",
                    cx.listener(|this, _ev, _w, cx| {
                        this.stop_file_channel();
                        this.notify_info("文件通道已断开", cx);
                    }),
                ));
        } else if !devices.is_empty() {
            for (idx, dev) in devices.into_iter().take(3).enumerate() {
                let name = dev.name.clone();
                header_actions = header_actions.child(zr_button(
                    ("ft-quick-dev", idx),
                    &theme,
                    BtnKind::Primary,
                    BtnSize::Compact,
                    Some(IconName::Plug),
                    format!("连接 {name}"),
                    cx.listener(move |this, _ev, window, cx| {
                        this.connect_saved_device(dev.clone(), true, window, cx);
                    }),
                ));
            }
        } else {
            header_actions = header_actions.child(zr_button(
                "ft-goto-remote",
                &theme,
                BtnKind::Primary,
                BtnSize::Compact,
                Some(IconName::Monitor),
                "输入识别码连接",
                cx.listener(|this, _ev, _w, cx| {
                    this.nav = NavPage::Remote;
                    cx.notify();
                }),
            ));
        }

        // Local rows
        let mut local_list = div().flex().flex_col().gap(px(4.0)).w_full();
        if self.local_files.is_empty() {
            local_list = local_list.child(
                Empty::new().description("本地目录为空，可将需要发送的文件放入此目录"),
            );
        } else {
            for (idx, entry) in self.local_files.iter().take(24).enumerate() {
                let name = entry.name.clone();
                let is_dir = entry.is_dir;
                let size_str = format_size(entry.size, is_dir);
                let local_path = self.local_file_dir.join(&name);
                let remote_target = if self.remote_rel_path.is_empty() {
                    name.clone()
                } else {
                    format!("{}/{}", self.remote_rel_path, name)
                };
                let hover_bg = theme.neutral.hover;

                local_list = local_list.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .w_full()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(8.0))
                        .hover(move |s| s.bg(hover_bg))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .min_w_0()
                                .child(
                                    Icon::new(if is_dir {
                                        IconName::Folder
                                    } else {
                                        IconName::File
                                    })
                                    .size_units(15.0)
                                    .color(if is_dir {
                                        theme.warning.suppl
                                    } else {
                                        theme.info.suppl
                                    }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.neutral.text_1)
                                        .child(name),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.neutral.text_3)
                                        .child(size_str),
                                )
                                .when(!is_dir && file_connected, |r| {
                                    r.child(zr_button(
                                        ("file-up", idx),
                                        &theme,
                                        BtnKind::Primary,
                                        BtnSize::Compact,
                                        Some(IconName::Upload),
                                        "上传",
                                        cx.listener(move |this, _ev, _w, cx| {
                                            if let Some(s) = &this.file_session {
                                                s.send(EngineCommand::UploadFile {
                                                    local_path: local_path.clone(),
                                                    remote_rel_path: remote_target.clone(),
                                                });
                                                this.notify_info(
                                                    format!("正在上传 {} ...", remote_target),
                                                    cx,
                                                );
                                            }
                                        }),
                                    ))
                                }),
                        ),
                );
            }
        }

        // Remote rows
        let mut remote_list = div().flex().flex_col().gap(px(4.0)).w_full();
        if self.remote_files.is_empty() {
            remote_list = remote_list.child(Empty::new().description(if file_connected {
                "远端共享目录暂无文件"
            } else {
                "请先选择设备连接，或在「远程控制」中点击「仅传文件」"
            }));
        } else {
            for (idx, entry) in self.remote_files.iter().take(24).enumerate() {
                let name = entry.name.clone();
                let is_dir = entry.is_dir;
                let size_str = format_size(entry.size, is_dir);
                let rel_item = if self.remote_rel_path.is_empty() {
                    name.clone()
                } else {
                    format!("{}/{}", self.remote_rel_path, name)
                };
                let dest_path: PathBuf = self.local_file_dir.join(&name);
                let hover_bg = theme.neutral.hover;

                remote_list = remote_list.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .w_full()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(8.0))
                        .hover(move |s| s.bg(hover_bg))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .min_w_0()
                                .child(
                                    Icon::new(if is_dir {
                                        IconName::Folder
                                    } else {
                                        IconName::File
                                    })
                                    .size_units(15.0)
                                    .color(if is_dir {
                                        theme.warning.suppl
                                    } else {
                                        theme.info.suppl
                                    }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.neutral.text_1)
                                        .child(name),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.neutral.text_3)
                                        .child(size_str),
                                )
                                .when(!is_dir && file_connected, |r| {
                                    r.child(zr_button(
                                        ("file-down", idx),
                                        &theme,
                                        BtnKind::Primary,
                                        BtnSize::Compact,
                                        Some(IconName::Download),
                                        "下载",
                                        cx.listener(move |this, _ev, _w, cx| {
                                            if let Some(s) = &this.file_session {
                                                s.send(EngineCommand::DownloadFile {
                                                    remote_rel_path: rel_item.clone(),
                                                    local_dest: dest_path.clone(),
                                                });
                                                this.notify_info(
                                                    format!("正在下载 {} ...", rel_item),
                                                    cx,
                                                );
                                            }
                                        }),
                                    ))
                                }),
                        ),
                );
            }
        }

        let local_card = bento_card(&theme)
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.neutral.text_1)
                            .child("本地目录"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.neutral.text_3)
                            .child(local_dir_str),
                    ),
            )
            .child(Divider::new())
            .child(local_list);

        let remote_card = bento_card(&theme)
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.neutral.text_1)
                            .child("远端目录"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.neutral.text_3)
                            .child(remote_dir_str),
                    ),
            )
            .child(Divider::new())
            .child(remote_list);

        let progress_banner = self.file_transfer_progress.as_ref().map(|p| {
            let pct = if p.total_bytes == 0 {
                100.0f32
            } else {
                ((p.transferred_bytes as f64 / p.total_bytes as f64) * 100.0).clamp(0.0, 100.0) as f32
            };
            let dir_label = if p.is_upload { "正在上传" } else { "正在下载" };
            let speed_str = format!("{}/s", format_size(p.bytes_per_sec, false));
            let detail = format!(
                "{} / {} · {:.0}% · {}",
                format_size(p.transferred_bytes, false),
                format_size(p.total_bytes, false),
                pct,
                speed_str
            );
            bento_card(&theme)
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.primary.base)
                                        .child(format!("{dir_label} {}", p.file_name)),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.neutral.text_3)
                                        .child(detail),
                                ),
                        )
                        .child(zr_button(
                            "ft-cancel-transfer",
                            &theme,
                            BtnKind::DangerSoft,
                            BtnSize::Compact,
                            Some(IconName::X),
                            "取消",
                            cx.listener(|this, _ev, _w, cx| {
                                if let Some(s) = &this.file_session {
                                    s.cancel_file_transfer();
                                }
                                this.file_transfer_progress = None;
                                cx.notify();
                            }),
                        )),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(6.0))
                        .rounded(px(3.0))
                        .bg(theme.neutral.hover)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(pct / 100.0))
                                .bg(theme.primary.base),
                        ),
                )
        });

        div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(16.0))
            .child(page_header(
                &theme,
                "文件传输",
                "端到端加密文件通道，独立于远程桌面会话",
                Some(header_actions.into_any_element()),
            ))
            .when_some(progress_banner, |el, banner| el.child(banner))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(if upload_allowed {
                        meta_pill("允许上传", theme.success.light_9, theme.success.base)
                    } else {
                        meta_pill("禁止上传", theme.warning.light_9, theme.warning.base)
                    })
                    .child(if download_allowed {
                        meta_pill("允许下载", theme.success.light_9, theme.success.base)
                    } else {
                        meta_pill("禁止下载", theme.warning.light_9, theme.warning.base)
                    })
                    .child(zr_button(
                        "ft-perm-settings",
                        &theme,
                        BtnKind::Ghost,
                        BtnSize::Compact,
                        None,
                        "调整权限",
                        cx.listener(|this, _ev, _w, cx| {
                            this.open_settings_tab(SettingsTab::Security, cx);
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(20.0))
                    .w_full()
                    .items_start()
                    .child(div().flex().flex_1().min_w_0().child(local_card))
                    .child(div().flex().flex_1().min_w_0().child(remote_card)),
            )
    }
}

fn format_size(bytes: u64, is_dir: bool) -> String {
    if is_dir {
        "目录".into()
    } else if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}
