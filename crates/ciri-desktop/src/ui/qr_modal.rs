use std::path::PathBuf;
use std::sync::atomic::Ordering;

use ciri_access::format_device_id;
use ciri_media::MediaMode;
use gpui::{
    ClipboardEntry, ClipboardItem, Context, FontWeight, Image as GpuiImage,
    ImageFormat as GpuiImageFormat, PathPromptOptions, Window, div, prelude::*, px,
};
use liora_components::{QrCode, QrEcLevel};
use liora_core::{Config, ThemeMode};
use liora_icons_lucide::IconName;

use crate::diagnostics::{log_info, log_warn};
use crate::qr_share::{
    ParsedQrPayload, QrShareKind, decode_qr_from_bytes, decode_qr_from_file, parse_qr_payload,
    render_qr_png_bytes,
};
use crate::storage::{
    PreferencesConfigShare, ServerConfigShare, decode_preferences_config_code,
    encode_preferences_config_code, encode_server_config_code, now_epoch_ms,
};
use crate::viewport::FitMode;

use super::widgets::{
    BtnKind, BtnSize, apply_zireael_theme, bento_card, inset_panel, sr_icon_button, zr_button,
};
use super::{NavPage, QualityPreset, ZireaelApp};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum QrModalMode {
    Show,
    Scan,
}

#[derive(Clone, Debug)]
pub(super) struct QrModalState {
    pub kind: QrShareKind,
    pub mode: QrModalMode,
    pub payload: String,
    pub display_hint: String,
    pub error_hint: Option<String>,
}

fn compact_payload_preview(kind: QrShareKind, payload: &str) -> String {
    if kind == QrShareKind::DeviceId {
        return payload.to_owned();
    }
    let chars: Vec<char> = payload.chars().collect();
    if chars.len() <= 38 {
        payload.to_owned()
    } else {
        let head: String = chars[..22].iter().collect();
        let tail: String = chars[chars.len() - 10..].iter().collect();
        format!("{head}…{tail}")
    }
}

fn default_qr_save_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
    #[cfg(not(target_os = "windows"))]
    let home = std::env::var_os("HOME").map(PathBuf::from);

    if let Some(base) = home {
        for sub in ["Downloads", "Pictures", "Desktop"] {
            let candidate = base.join(sub);
            if candidate.is_dir() {
                return candidate;
            }
        }
        return base;
    }
    std::env::temp_dir()
}

impl ZireaelApp {
    pub(super) fn open_qr_show_device_id(&mut self, cx: &mut Context<Self>) {
        let formatted = format_device_id(&self.settings.device_id);
        self.qr_modal = Some(QrModalState {
            kind: QrShareKind::DeviceId,
            mode: QrModalMode::Show,
            payload: formatted.clone(),
            display_hint: formatted,
            error_hint: None,
        });
        cx.notify();
    }

    pub(super) fn open_qr_show_server_config(&mut self, cx: &mut Context<Self>) {
        let server_addr = self.server_addr_input.read(cx).value().trim().to_owned();
        let relay_addr = self.relay_addr_input.read(cx).value().trim().to_owned();
        let server_key = self.server_key_input.read(cx).value().trim().to_owned();
        match encode_server_config_code(
            &server_addr,
            &relay_addr,
            &server_key,
            self.settings.auto_lan_direct,
        ) {
            Ok(code) => {
                let preview = compact_payload_preview(QrShareKind::ServerConfig, &code);
                self.qr_modal = Some(QrModalState {
                    kind: QrShareKind::ServerConfig,
                    mode: QrModalMode::Show,
                    payload: code,
                    display_hint: preview,
                    error_hint: None,
                });
                cx.notify();
            }
            Err(err) => {
                self.notify_error(format!("生成服务器配置二维码失败: {err}"), cx);
            }
        }
    }

    pub(super) fn open_qr_show_preferences(&mut self, cx: &mut Context<Self>) {
        match encode_preferences_config_code(&self.settings) {
            Ok(code) => {
                let preview = compact_payload_preview(QrShareKind::PreferencesConfig, &code);
                self.qr_modal = Some(QrModalState {
                    kind: QrShareKind::PreferencesConfig,
                    mode: QrModalMode::Show,
                    payload: code,
                    display_hint: preview,
                    error_hint: None,
                });
                cx.notify();
            }
            Err(err) => {
                self.notify_error(format!("生成配置中心二维码失败: {err}"), cx);
            }
        }
    }

    pub(super) fn open_qr_scan(&mut self, kind: QrShareKind, cx: &mut Context<Self>) {
        self.qr_modal = Some(QrModalState {
            kind,
            mode: QrModalMode::Scan,
            payload: String::new(),
            display_hint: String::new(),
            error_hint: None,
        });
        cx.notify();
    }

    pub(super) fn export_preferences_to_clipboard(&mut self, cx: &mut Context<Self>) {
        match encode_preferences_config_code(&self.settings) {
            Ok(code) => {
                cx.write_to_clipboard(ClipboardItem::new_string(code));
                log_info("settings", "已导出配置中心偏好码（zrp1:）到剪贴板");
                self.notify_success("配置中心偏好码（zrp1:）已复制到剪贴板", cx);
            }
            Err(err) => {
                self.notify_error(format!("导出偏好配置失败: {err}"), cx);
            }
        }
    }

    pub(super) fn import_preferences_from_clipboard(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(raw) = cx.read_from_clipboard().and_then(|c| c.text()) else {
            self.notify_error("剪贴板为空，请先复制 zrp1: 偏好配置码", cx);
            return;
        };
        match decode_preferences_config_code(&raw) {
            Ok(share) => {
                self.apply_preferences_share(share, window, cx);
            }
            Err(err) => {
                self.notify_error(format!("导入偏好配置失败: {err}"), cx);
            }
        }
    }

    fn copy_qr_image_to_clipboard(&mut self, payload: String, cx: &mut Context<Self>) {
        match render_qr_png_bytes(&payload) {
            Ok(png_bytes) => {
                let image = GpuiImage::from_bytes(GpuiImageFormat::Png, png_bytes);
                cx.write_to_clipboard(ClipboardItem::new_image(&image));
                self.notify_success("二维码图片已复制到剪贴板", cx);
            }
            Err(err) => {
                self.notify_error(format!("复制二维码图片失败: {err}"), cx);
            }
        }
    }

    fn save_qr_image_to_disk(
        &mut self,
        kind: QrShareKind,
        payload: String,
        cx: &mut Context<Self>,
    ) {
        let dir = default_qr_save_dir();
        let file_name = format!("{}-{}.png", kind.file_stem(), now_epoch_ms() / 1000);
        let target = dir.join(file_name);
        match render_qr_png_bytes(&payload).and_then(|bytes| {
            std::fs::write(&target, bytes)?;
            Ok(target)
        }) {
            Ok(saved) => {
                log_info("qr", &format!("已保存二维码图片: {}", saved.display()));
                self.notify_success(format!("二维码已保存至 {}", saved.display()), cx);
            }
            Err(err) => {
                self.notify_error(format!("保存二维码失败: {err}"), cx);
            }
        }
    }

    fn recognize_qr_from_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            self.set_qr_scan_error("剪贴板为空，请先截图或复制二维码图片/配置码", cx);
            return;
        };

        // 1. Prefer image entry in clipboard (e.g. screenshot or copied QR image).
        for entry in item.entries() {
            if let ClipboardEntry::Image(img) = entry {
                match decode_qr_from_bytes(img.bytes()).and_then(|raw| parse_qr_payload(&raw)) {
                    Ok(parsed) => {
                        self.apply_parsed_qr_payload(parsed, window, cx);
                        return;
                    }
                    Err(err) => {
                        self.set_qr_scan_error(format!("{err}"), cx);
                        return;
                    }
                }
            }
        }

        // 2. Check copied image file path in clipboard.
        for entry in item.entries() {
            if let ClipboardEntry::ExternalPaths(paths) = entry {
                if let Some(first) = paths.paths().first() {
                    match decode_qr_from_file(first).and_then(|raw| parse_qr_payload(&raw)) {
                        Ok(parsed) => {
                            self.apply_parsed_qr_payload(parsed, window, cx);
                            return;
                        }
                        Err(err) => {
                            self.set_qr_scan_error(format!("{err}"), cx);
                            return;
                        }
                    }
                }
            }
        }

        // 3. Fallback: recognize clipboard text (1:1 parity with QR payload).
        if let Some(text) = item.text() {
            match parse_qr_payload(&text) {
                Ok(parsed) => {
                    self.apply_parsed_qr_payload(parsed, window, cx);
                    return;
                }
                Err(err) => {
                    self.set_qr_scan_error(format!("{err}"), cx);
                    return;
                }
            }
        }

        self.set_qr_scan_error("剪贴板中未检测到二维码图片或有效配置码", cx);
    }

    fn recognize_qr_from_file_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择包含飞燕二维码的图片文件（PNG / JPG / WebP）".into()),
        });
        let tokio = self.tokio.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let (tx, done_rx) = async_channel::bounded(1);
            tokio.spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    let raw = decode_qr_from_file(&path)?;
                    parse_qr_payload(&raw)
                })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("后台识别任务异常: {e}")));
                let _ = tx.send(res).await;
            });
            if let Ok(res) = done_rx.recv().await {
                let _ = this.update_in(cx, |view, window, cx| match res {
                    Ok(parsed) => view.apply_parsed_qr_payload(parsed, window, cx),
                    Err(err) => view.set_qr_scan_error(format!("{err}"), cx),
                });
            }
        })
        .detach();
    }

    fn set_qr_scan_error(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        let msg = msg.into();
        log_warn("qr", &msg);
        if let Some(m) = self.qr_modal.as_mut() {
            m.error_hint = Some(msg.clone());
        }
        self.notify_error(msg, cx);
        cx.notify();
    }

    fn apply_parsed_qr_payload(
        &mut self,
        parsed: ParsedQrPayload,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.qr_modal = None;
        match parsed {
            ParsedQrPayload::DeviceId(formatted_id) => {
                self.quick_target_input
                    .update(cx, |inp, cx| inp.set_value(formatted_id.clone(), cx));
                self.nav = NavPage::Remote;
                log_info("qr", &format!("已识别设备识别码: {formatted_id}"));
                self.notify_success(format!("已识别并填入设备识别码：{formatted_id}"), cx);
                cx.notify();
            }
            ParsedQrPayload::ServerConfig(share) => {
                self.apply_server_config_share(share, cx);
            }
            ParsedQrPayload::PreferencesConfig(share) => {
                self.apply_preferences_share(share, window, cx);
            }
        }
    }

    fn apply_server_config_share(&mut self, share: ServerConfigShare, cx: &mut Context<Self>) {
        self.settings.server_addr = share.s.clone();
        self.settings.relay_addr = share.r.clone();
        self.settings.server_key = share.k.clone();
        self.settings.auto_lan_direct = share.p;
        self.server_addr_input
            .update(cx, |i, cx| i.set_value(share.s, cx));
        self.relay_addr_input
            .update(cx, |i, cx| i.set_value(share.r, cx));
        self.server_key_input
            .update(cx, |i, cx| i.set_value(share.k, cx));
        self.sw_auto_lan_direct
            .update(cx, |sw, cx| sw.set_checked(share.p, cx));
        self.persist_settings_and_sync(cx);
        if self.is_host_running() {
            if let Ok(mut guard) = self.lan_host.lock() {
                if let Some(old) = guard.take() {
                    old.stop();
                }
            }
            self.start_host_service();
        }
        log_info(
            "qr",
            &format!(
                "已识别并导入服务器配置 server={} relay={}",
                self.settings.server_addr, self.settings.relay_addr
            ),
        );
        self.notify_success(
            format!("已识别并导入服务器配置：{}", self.settings.server_addr),
            cx,
        );
        self.refresh_online_status(cx);
        cx.notify();
    }

    fn apply_preferences_share(
        &mut self,
        share: PreferencesConfigShare,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        share.apply_to(&mut self.settings);
        let next_theme = match self.settings.theme_mode.as_str() {
            "light" => ThemeMode::Light,
            "dark" => ThemeMode::Dark,
            _ => ThemeMode::System,
        };
        self.theme_mode = next_theme;
        apply_zireael_theme(window, cx, next_theme);
        self.quality_preset = QualityPreset::from_index(self.settings.default_quality);
        self.last_h264_preset = if self.quality_preset == QualityPreset::Exact4K {
            QualityPreset::Balanced900
        } else {
            self.quality_preset
        };
        self.media_mode = match self.settings.default_media_mode.as_str() {
            "motion" => MediaMode::Motion,
            "exact" => MediaMode::Exact,
            _ => MediaMode::Auto,
        };
        self.fit_mode = match self.settings.default_fit_mode.as_str() {
            "actual" => FitMode::Actual,
            _ => FitMode::Fit,
        };

        let s = self.settings.clone();
        self.sw_allow_temp
            .update(cx, |sw, cx| sw.set_checked(s.allow_temp_password, cx));
        self.sw_rotate_temp
            .update(cx, |sw, cx| sw.set_checked(s.rotate_temp_on_disconnect, cx));
        self.sw_clip_read
            .update(cx, |sw, cx| sw.set_checked(s.allow_clipboard_read, cx));
        self.sw_clip_write
            .update(cx, |sw, cx| sw.set_checked(s.allow_clipboard_write, cx));
        self.sw_file_upload
            .update(cx, |sw, cx| sw.set_checked(s.allow_file_upload, cx));
        self.sw_file_download
            .update(cx, |sw, cx| sw.set_checked(s.allow_file_download, cx));
        self.sw_privacy_on_connect
            .update(cx, |sw, cx| sw.set_checked(s.privacy_mode_on_connect, cx));
        self.sw_privacy_all_monitors
            .update(cx, |sw, cx| sw.set_checked(s.privacy_all_monitors, cx));
        self.sw_lock_on_disconnect
            .update(cx, |sw, cx| sw.set_checked(s.lock_on_disconnect, cx));
        self.sw_mute_on_connect
            .update(cx, |sw, cx| sw.set_checked(s.mute_audio_on_connect, cx));
        self.sw_allow_remote_unlock
            .update(cx, |sw, cx| sw.set_checked(s.allow_remote_unlock, cx));
        self.sw_view_only_default
            .update(cx, |sw, cx| sw.set_checked(s.view_only_default, cx));
        self.sw_auto_start_host
            .update(cx, |sw, cx| sw.set_checked(s.auto_start_host, cx));
        self.sw_tray_resident
            .update(cx, |sw, cx| sw.set_checked(s.tray_resident, cx));
        self.sw_lan_discovery
            .update(cx, |sw, cx| sw.set_checked(s.lan_discovery_enabled, cx));
        self.sw_lan_discoverable
            .update(cx, |sw, cx| sw.set_checked(s.lan_discoverable, cx));
        self.sw_auto_lan_direct
            .update(cx, |sw, cx| sw.set_checked(s.auto_lan_direct, cx));
        self.sw_allow_terminal
            .update(cx, |sw, cx| sw.set_checked(s.allow_terminal, cx));
        self.sw_allow_port_forward
            .update(cx, |sw, cx| sw.set_checked(s.allow_port_forward, cx));
        self.lan_discoverable
            .store(s.lan_discoverable, Ordering::Relaxed);
        self.privacy_text_input
            .update(cx, |inp, cx| inp.set_value(s.privacy_custom_text.clone(), cx));
        crate::tray::apply_tray_resident_mode(s.tray_resident, cx);
        self.persist_settings_and_sync(cx);
        log_info("qr", "已同步配置中心偏好（zrp1:）");
        self.notify_success("已导入并应用配置中心偏好（已保留本机识别码与密码）", cx);
        cx.notify();
    }

    pub(super) fn render_qr_modal(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let modal = self.qr_modal.as_ref()?.clone();
        let theme = cx.global::<Config>().theme.clone();
        let kind = modal.kind;
        let payload_copy = modal.payload.clone();
        let payload_img = modal.payload.clone();
        let payload_save = modal.payload.clone();

        let header = div()
            .flex()
            .items_start()
            .justify_between()
            .gap(px(12.0))
            .w_full()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.neutral.text_1)
                            .child(match modal.mode {
                                QrModalMode::Show => kind.title(),
                                QrModalMode::Scan => kind.scan_title(),
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.neutral.text_3)
                            .child(match modal.mode {
                                QrModalMode::Show => kind.subtitle(),
                                QrModalMode::Scan => {
                                    "支持识别剪贴板二维码截图、本地图片文件或已复制的识别码/配置码"
                                }
                            }),
                    ),
            )
            .child(sr_icon_button(
                "qr-modal-close",
                &theme,
                BtnKind::Ghost,
                BtnSize::Compact,
                IconName::X,
                cx.listener(|this, _ev, _w, cx| {
                    this.qr_modal = None;
                    cx.notify();
                }),
            ));

        let card = match modal.mode {
            QrModalMode::Show => bento_card(&theme)
                .w(px(420.0))
                .gap(px(16.0))
                .shadow_lg()
                .child(header)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(12.0))
                        .w_full()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .p(px(16.0))
                                .rounded(px(14.0))
                                .bg(gpui::white())
                                .border_1()
                                .border_color(theme.neutral.border)
                                .shadow_sm()
                                .child(
                                    QrCode::new(modal.payload.clone())
                                        .size(px(216.0))
                                        .quiet_zone(2)
                                        .rounded_modules()
                                        .rounded_finders()
                                        .ec_level(QrEcLevel::Medium)
                                        .foreground(gpui::rgb(0x18181b).into())
                                        .background(gpui::white()),
                                ),
                        )
                        .child(
                            inset_panel(&theme)
                                .w_full()
                                .py(px(8.0))
                                .px(px(12.0))
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.neutral.text_3)
                                        .flex_none()
                                        .child("剪贴板内容"),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.neutral.text_1)
                                        .truncate()
                                        .child(modal.display_hint),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .w_full()
                        .child(zr_button(
                            "qr-copy-text",
                            &theme,
                            BtnKind::Secondary,
                            BtnSize::Compact,
                            Some(IconName::Copy),
                            "复制内容",
                            cx.listener(move |this, _ev, _w, cx| {
                                this.copy_text("二维码内容", payload_copy.clone(), cx);
                            }),
                        ))
                        .child(zr_button(
                            "qr-copy-img",
                            &theme,
                            BtnKind::Secondary,
                            BtnSize::Compact,
                            Some(IconName::Image),
                            "复制图片",
                            cx.listener(move |this, _ev, _w, cx| {
                                this.copy_qr_image_to_clipboard(payload_img.clone(), cx);
                            }),
                        ))
                        .child(zr_button(
                            "qr-save-png",
                            &theme,
                            BtnKind::Primary,
                            BtnSize::Compact,
                            Some(IconName::Download),
                            "保存 PNG",
                            cx.listener(move |this, _ev, _w, cx| {
                                this.save_qr_image_to_disk(kind, payload_save.clone(), cx);
                            }),
                        )),
                ),
            QrModalMode::Scan => bento_card(&theme)
                .w(px(420.0))
                .gap(px(14.0))
                .shadow_lg()
                .child(header)
                .when_some(modal.error_hint, |c, hint| {
                    c.child(
                        div()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(8.0))
                            .bg(theme.danger.light_9)
                            .border_1()
                            .border_color(theme.danger.base.opacity(0.25))
                            .text_xs()
                            .text_color(theme.danger.base)
                            .child(hint),
                    )
                })
                .child(
                    inset_panel(&theme)
                        .gap(px(10.0))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.neutral.text_2)
                                .child("识别成功后会自动按类型应用：识别码填入连接栏、zr1 自动导入服务器、zrp1 自动同步配置中心偏好。"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .pt(px(2.0))
                                .child(zr_button(
                                    "qr-scan-clipboard",
                                    &theme,
                                    BtnKind::Primary,
                                    BtnSize::Regular,
                                    Some(IconName::Clipboard),
                                    "从剪贴板识别",
                                    cx.listener(|this, _ev, window, cx| {
                                        this.recognize_qr_from_clipboard(window, cx);
                                    }),
                                ))
                                .child(zr_button(
                                    "qr-scan-file",
                                    &theme,
                                    BtnKind::Secondary,
                                    BtnSize::Regular,
                                    Some(IconName::Image),
                                    "选择二维码图片",
                                    cx.listener(|this, _ev, window, cx| {
                                        this.recognize_qr_from_file_picker(window, cx);
                                    }),
                                )),
                        ),
                ),
        };

        Some(
            div()
                .id("qr-modal-backdrop")
                .absolute()
                .inset_0()
                .bg(gpui::rgba(0x00000088))
                .flex()
                .items_center()
                .justify_center()
                .child(card),
        )
    }
}
