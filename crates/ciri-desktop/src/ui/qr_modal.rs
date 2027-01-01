use std::path::PathBuf;
use std::sync::atomic::Ordering;

use ciri_access::format_device_id;
use ciri_media::MediaMode;
use gpui::{
    ClipboardEntry, ClipboardItem, Context, FontWeight, Image as GpuiImage,
    ImageFormat as GpuiImageFormat, PathPromptOptions, Window, div, img, prelude::*, px,
};
use liora_components::{QrCode, QrEcLevel};
use liora_core::{Config, ThemeMode};
use liora_icons_lucide::IconName;

use crate::brand_icon::brand_icon_render_image;
use crate::diagnostics::{log_info, log_warn};
use crate::os_icon::OsKind;
use crate::qr_share::{
    ConnectQrPasswordMode, ParsedQrPayload, QrShareKind, decode_qr_from_bytes, decode_qr_from_file,
    parse_qr_payload, render_qr_png_bytes,
};
use crate::storage::{
    ConnectConfigShare, ConnectionProfile, PreferencesConfigShare, ServerConfigShare,
    decode_preferences_config_code, encode_connect_config_code, encode_preferences_config_code,
    encode_server_config_code, now_epoch_ms,
};
use crate::viewport::FitMode;

use super::widgets::{
    BtnKind, BtnSize, apply_zireael_theme, bento_card, inset_panel, meta_pill, segmented_bar,
    sr_icon_button, zr_button,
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
    pub title_override: Option<String>,
    pub payload: String,
    pub display_hint: String,
    pub summary_tags: Vec<String>,
    pub connect_pw_mode: ConnectQrPasswordMode,
    /// Ephemeral verified fixed password (never persisted; cleared when modal closes).
    pub verified_fixed_pw: Option<String>,
    pub needs_fixed_verify: bool,
    pub error_hint: Option<String>,
}

fn compact_payload_preview(payload: &str) -> String {
    let chars: Vec<char> = payload.chars().collect();
    if chars.len() <= 38 {
        payload.to_owned()
    } else {
        let head: String = chars[..22].iter().collect();
        let tail: String = chars[chars.len() - 10..].iter().collect();
        format!("{head}…{tail}")
    }
}

fn local_hostname_label() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_default()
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
    fn build_local_connect_qr(
        &self,
        pw_mode: ConnectQrPasswordMode,
        verified_fixed_pw: Option<String>,
    ) -> QrModalState {
        let formatted_id = format_device_id(&self.settings.device_id);
        let has_server = self.settings.has_relay_server();
        let (s, r, k) = if has_server {
            (
                self.settings.server_addr.clone(),
                self.settings.relay_addr.clone(),
                self.settings.server_key.clone(),
            )
        } else {
            (String::new(), String::new(), String::new())
        };

        match pw_mode {
            ConnectQrPasswordMode::IdOnly => QrModalState {
                kind: QrShareKind::Connect,
                mode: QrModalMode::Show,
                title_override: None,
                payload: formatted_id.clone(),
                display_hint: formatted_id.clone(),
                summary_tags: vec![format!("识别码 {formatted_id}"), "不含密码".into()],
                connect_pw_mode: pw_mode,
                verified_fixed_pw,
                needs_fixed_verify: false,
                error_hint: None,
            },
            ConnectQrPasswordMode::Temp => {
                if !self.settings.allow_temp_password {
                    return QrModalState {
                        kind: QrShareKind::Connect,
                        mode: QrModalMode::Show,
                        title_override: None,
                        payload: formatted_id.clone(),
                        display_hint: formatted_id.clone(),
                        summary_tags: vec![format!("识别码 {formatted_id}"), "未启用临时密码".into()],
                        connect_pw_mode: pw_mode,
                        verified_fixed_pw,
                        needs_fixed_verify: false,
                        error_hint: Some(
                            "当前未开启临时密码，已回退为仅识别码；可切换至「固定密码」或在安全设置中开启临时密码"
                                .into(),
                        ),
                    };
                }
                let share = ConnectConfigShare {
                    v: 1,
                    id: self.settings.device_id.clone(),
                    pw: self.temp_password.clone(),
                    pm: "temp".into(),
                    n: local_hostname_label(),
                    os: OsKind::current().as_str().to_owned(),
                    s,
                    r,
                    k,
                    p: self.settings.auto_lan_direct,
                };
                let payload = encode_connect_config_code(&share).unwrap_or_else(|_| formatted_id.clone());
                let mut tags = vec![format!("识别码 {formatted_id}"), "含临时密码".into()];
                if has_server {
                    tags.push("含服务器配置".into());
                }
                QrModalState {
                    kind: QrShareKind::Connect,
                    mode: QrModalMode::Show,
                    title_override: None,
                    display_hint: compact_payload_preview(&payload),
                    payload,
                    summary_tags: tags,
                    connect_pw_mode: pw_mode,
                    verified_fixed_pw,
                    needs_fixed_verify: false,
                    error_hint: None,
                }
            }
            ConnectQrPasswordMode::Fixed => {
                let fixed_ready = self.settings.fixed_password_enabled
                    && self.settings.fixed_password_hash.is_some();
                if !fixed_ready {
                    return QrModalState {
                        kind: QrShareKind::Connect,
                        mode: QrModalMode::Show,
                        title_override: None,
                        payload: formatted_id.clone(),
                        display_hint: formatted_id.clone(),
                        summary_tags: vec![format!("识别码 {formatted_id}"), "未启用固定密码".into()],
                        connect_pw_mode: pw_mode,
                        verified_fixed_pw: None,
                        needs_fixed_verify: false,
                        error_hint: Some(
                            "尚未启用固定密码，请先在「设置中心 → 安全与权限」中设置固定密码"
                                .into(),
                        ),
                    };
                }
                let Some(pw) = verified_fixed_pw.clone() else {
                    return QrModalState {
                        kind: QrShareKind::Connect,
                        mode: QrModalMode::Show,
                        title_override: None,
                        payload: String::new(),
                        display_hint: String::new(),
                        summary_tags: vec![format!("识别码 {formatted_id}"), "待验证固定密码".into()],
                        connect_pw_mode: pw_mode,
                        verified_fixed_pw: None,
                        needs_fixed_verify: true,
                        error_hint: None,
                    };
                };
                let share = ConnectConfigShare {
                    v: 1,
                    id: self.settings.device_id.clone(),
                    pw,
                    pm: "fixed".into(),
                    n: local_hostname_label(),
                    os: OsKind::current().as_str().to_owned(),
                    s,
                    r,
                    k,
                    p: self.settings.auto_lan_direct,
                };
                let payload = encode_connect_config_code(&share).unwrap_or_else(|_| formatted_id.clone());
                let mut tags = vec![format!("识别码 {formatted_id}"), "含固定密码".into()];
                if has_server {
                    tags.push("含服务器配置".into());
                }
                QrModalState {
                    kind: QrShareKind::Connect,
                    mode: QrModalMode::Show,
                    title_override: None,
                    display_hint: compact_payload_preview(&payload),
                    payload,
                    summary_tags: tags,
                    connect_pw_mode: pw_mode,
                    verified_fixed_pw,
                    needs_fixed_verify: false,
                    error_hint: None,
                }
            }
        }
    }

    pub(super) fn open_qr_show_device_id(&mut self, cx: &mut Context<Self>) {
        self.qr_fixed_pw_input
            .update(cx, |inp, cx| inp.set_value("", cx));
        let default_mode = if self.settings.allow_temp_password {
            ConnectQrPasswordMode::Temp
        } else if self.settings.fixed_password_enabled && self.settings.fixed_password_hash.is_some()
        {
            ConnectQrPasswordMode::Fixed
        } else {
            ConnectQrPasswordMode::IdOnly
        };
        self.qr_modal = Some(self.build_local_connect_qr(default_mode, None));
        cx.notify();
    }

    pub(super) fn open_qr_show_saved_device(
        &mut self,
        dev: &ConnectionProfile,
        cx: &mut Context<Self>,
    ) {
        let resolved = dev.resolved_with(&self.settings);
        let formatted_id = format_device_id(&resolved.peer_id);
        let has_pw = !resolved.password.trim().is_empty();
        let has_server = !resolved.hbbs.trim().is_empty() && !resolved.relay.trim().is_empty();
        let share = ConnectConfigShare {
            v: 1,
            id: resolved.peer_id.clone(),
            pw: resolved.password.clone(),
            pm: if has_pw { "fixed".into() } else { "none".into() },
            n: resolved.name.clone(),
            os: resolved.os_kind.clone(),
            s: resolved.hbbs.clone(),
            r: resolved.relay.clone(),
            k: resolved.relay_key.clone(),
            p: self.settings.auto_lan_direct,
        };
        match encode_connect_config_code(&share) {
            Ok(code) => {
                let mut tags = vec![format!("识别码 {formatted_id}")];
                tags.push(if has_pw {
                    "含已存密码".into()
                } else {
                    "不含密码".into()
                });
                if has_server {
                    tags.push("含服务器配置".into());
                }
                self.qr_modal = Some(QrModalState {
                    kind: QrShareKind::Connect,
                    mode: QrModalMode::Show,
                    title_override: Some(format!("分享设备 · {}", resolved.name)),
                    display_hint: compact_payload_preview(&code),
                    payload: code,
                    summary_tags: tags,
                    connect_pw_mode: ConnectQrPasswordMode::IdOnly,
                    verified_fixed_pw: None,
                    needs_fixed_verify: false,
                    error_hint: None,
                });
                cx.notify();
            }
            Err(err) => {
                self.notify_error(format!("生成设备连接二维码失败: {err}"), cx);
            }
        }
    }

    pub(super) fn switch_connect_qr_mode(
        &mut self,
        mode: ConnectQrPasswordMode,
        cx: &mut Context<Self>,
    ) {
        let verified = self
            .qr_modal
            .as_ref()
            .and_then(|m| m.verified_fixed_pw.clone());
        if mode == ConnectQrPasswordMode::Fixed && verified.is_none() {
            self.qr_fixed_pw_input
                .update(cx, |inp, cx| inp.set_value("", cx));
        }
        self.qr_modal = Some(self.build_local_connect_qr(mode, verified));
        cx.notify();
    }

    pub(super) fn verify_qr_fixed_password(&mut self, cx: &mut Context<Self>) {
        let entered = self.qr_fixed_pw_input.read(cx).value().trim().to_owned();
        if entered.is_empty() {
            if let Some(m) = self.qr_modal.as_mut() {
                m.error_hint = Some("请输入本机固定密码以生成携带固定密码的连接二维码".into());
            }
            cx.notify();
            return;
        }
        let ok = self
            .settings
            .fixed_password_hash
            .as_ref()
            .is_some_and(|h| h.verify(&entered));
        if !ok {
            if let Some(m) = self.qr_modal.as_mut() {
                m.error_hint = Some("固定密码校验不匹配，请重新输入".into());
            }
            cx.notify();
            return;
        }
        self.qr_fixed_pw_input
            .update(cx, |inp, cx| inp.set_value("", cx));
        self.qr_modal = Some(self.build_local_connect_qr(
            ConnectQrPasswordMode::Fixed,
            Some(entered),
        ));
        cx.notify();
    }

    pub(super) fn open_qr_show_server_config(&mut self, cx: &mut Context<Self>) {
        let server_addr = self.server_addr_input.read(cx).value().trim().to_owned();
        let relay_addr = self.relay_addr_input.read(cx).value().trim().to_owned();
        let server_key = self.server_key_input.read(cx).value().trim().to_owned();
        let prefer_p2p = self.settings.auto_lan_direct;
        match encode_server_config_code(&server_addr, &relay_addr, &server_key, prefer_p2p) {
            Ok(code) => {
                let mut tags = vec![format!("信令 {server_addr}")];
                tags.push(if server_key.is_empty() {
                    "未设密钥".into()
                } else {
                    "含访问密钥".into()
                });
                tags.push(if prefer_p2p {
                    "P2P 优先".into()
                } else {
                    "仅中继".into()
                });
                self.qr_modal = Some(QrModalState {
                    kind: QrShareKind::ServerConfig,
                    mode: QrModalMode::Show,
                    title_override: None,
                    display_hint: compact_payload_preview(&code),
                    payload: code,
                    summary_tags: tags,
                    connect_pw_mode: ConnectQrPasswordMode::IdOnly,
                    verified_fixed_pw: None,
                    needs_fixed_verify: false,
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
                let theme_tag = match self.settings.theme_mode.as_str() {
                    "light" => "浅色主题",
                    "dark" => "深色主题",
                    _ => "跟随系统",
                };
                let q_tag = QualityPreset::from_index(self.settings.default_quality).label();
                self.qr_modal = Some(QrModalState {
                    kind: QrShareKind::PreferencesConfig,
                    mode: QrModalMode::Show,
                    title_override: None,
                    display_hint: compact_payload_preview(&code),
                    payload: code,
                    summary_tags: vec![
                        theme_tag.into(),
                        format!("默认画质 {q_tag}"),
                        "不含识别码与密码".into(),
                    ],
                    connect_pw_mode: ConnectQrPasswordMode::IdOnly,
                    verified_fixed_pw: None,
                    needs_fixed_verify: false,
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
            title_override: None,
            payload: String::new(),
            display_hint: String::new(),
            summary_tags: Vec::new(),
            connect_pw_mode: ConnectQrPasswordMode::IdOnly,
            verified_fixed_pw: None,
            needs_fixed_verify: false,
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
            ParsedQrPayload::ConnectConfig(c) => {
                let formatted_id = format_device_id(&c.id);
                self.quick_target_input
                    .update(cx, |inp, cx| inp.set_value(formatted_id.clone(), cx));
                let has_pw = !c.pw.trim().is_empty();
                if has_pw {
                    self.quick_password_input
                        .update(cx, |inp, cx| inp.set_value(c.pw.clone(), cx));
                }
                if !c.n.trim().is_empty() {
                    self.quick_name_input
                        .update(cx, |inp, cx| inp.set_value(c.n.clone(), cx));
                }
                let mut imported_server = false;
                if !self.settings.has_relay_server()
                    && !c.s.trim().is_empty()
                    && !c.r.trim().is_empty()
                {
                    self.apply_server_config_share(
                        ServerConfigShare {
                            v: 1,
                            s: c.s.clone(),
                            r: c.r.clone(),
                            k: c.k.clone(),
                            p: c.p,
                        },
                        cx,
                    );
                    imported_server = true;
                }
                self.nav = NavPage::Remote;
                let pw_desc = if has_pw {
                    match c.pm.as_str() {
                        "temp" => " + 临时密码",
                        "fixed" => " + 固定密码",
                        _ => " + 访问密码",
                    }
                } else {
                    ""
                };
                let srv_desc = if imported_server {
                    "（已自动补全服务器配置）"
                } else {
                    ""
                };
                log_info("qr", &format!("已识别连接信息: {formatted_id}{pw_desc}"));
                self.notify_success(
                    format!("已识别连接信息：{formatted_id}{pw_desc}{srv_desc}，点击「远程控制」即可连接"),
                    cx,
                );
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
        let is_local_connect =
            kind == QrShareKind::Connect && modal.title_override.is_none();
        let payload_copy = modal.payload.clone();
        let payload_img = modal.payload.clone();
        let payload_save = modal.payload.clone();

        let header_title = modal
            .title_override
            .clone()
            .unwrap_or_else(|| match modal.mode {
                QrModalMode::Show => kind.title().to_owned(),
                QrModalMode::Scan => kind.scan_title().to_owned(),
            });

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
                            .child(header_title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.neutral.text_3)
                            .child(match modal.mode {
                                QrModalMode::Show => kind.subtitle(),
                                QrModalMode::Scan => {
                                    "支持识别剪贴板二维码截图、本地图片文件或已复制的连接码/配置码"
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
            QrModalMode::Show => {
                let mut mode_switcher = None;
                if is_local_connect {
                    let owner = cx.entity().downgrade();
                    mode_switcher = Some(segmented_bar(
                        "qr-connect-pw-mode",
                        &theme,
                        vec![
                            (ConnectQrPasswordMode::Temp, "临时密码".into()),
                            (ConnectQrPasswordMode::Fixed, "固定密码".into()),
                            (ConnectQrPasswordMode::IdOnly, "仅识别码".into()),
                        ],
                        modal.connect_pw_mode,
                        move |next, _w, cx| {
                            let _ = owner.update(cx, |this, cx| {
                                this.switch_connect_qr_mode(next, cx);
                            });
                        },
                    ));
                }

                let mut tags_row = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .w_full();
                for tag in modal.summary_tags {
                    tags_row = tags_row.child(meta_pill(
                        tag,
                        theme.neutral.hover,
                        theme.neutral.text_2,
                    ));
                }

                let mut body = bento_card(&theme)
                    .w(px(436.0))
                    .gap(px(14.0))
                    .shadow_lg()
                    .child(header)
                    .when_some(mode_switcher, |c, sw| {
                        c.child(div().flex().justify_center().w_full().child(sw))
                    })
                    .when_some(modal.error_hint, |c, hint| {
                        c.child(
                            div()
                                .px(px(10.0))
                                .py(px(7.0))
                                .rounded(px(8.0))
                                .bg(theme.warning.light_9)
                                .border_1()
                                .border_color(theme.warning.base.opacity(0.30))
                                .text_xs()
                                .text_color(theme.warning.base)
                                .child(hint),
                        )
                    });

                if modal.needs_fixed_verify {
                    body = body.child(
                        inset_panel(&theme)
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.neutral.text_2)
                                    .child("出于安全考虑，本机不存储固定密码明文；请输入固定密码校验后生成连接二维码（关闭弹窗即销毁）："),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(div().flex_1().min_w_0().child(self.qr_fixed_pw_input.clone()))
                                    .child(zr_button(
                                        "qr-verify-fixed-btn",
                                        &theme,
                                        BtnKind::Primary,
                                        BtnSize::Compact,
                                        Some(IconName::Check),
                                        "验证生成",
                                        cx.listener(|this, _ev, _w, cx| {
                                            this.verify_qr_fixed_password(cx);
                                        }),
                                    )),
                            ),
                    );
                } else {
                    body = body
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(px(10.0))
                                .w_full()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .p(px(16.0))
                                        .rounded(px(16.0))
                                        .bg(gpui::white())
                                        .border_1()
                                        .border_color(theme.neutral.border)
                                        .shadow_sm()
                                        .child(
                                            QrCode::new(modal.payload.clone())
                                                .size(px(224.0))
                                                .quiet_zone(2)
                                                .rounded_modules()
                                                .rounded_finders()
                                                .ec_level(QrEcLevel::High)
                                                .foreground(gpui::rgb(0x18181b).into())
                                                .background(gpui::white())
                                                .logo(
                                                    img(brand_icon_render_image()).size_full(),
                                                )
                                                .logo_size_ratio(0.20)
                                                .logo_background(gpui::white()),
                                        ),
                                )
                                .child(tags_row)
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
                        );
                }
                body
            }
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
                                .child("识别成功后会自动按类型应用：zrc1 连接码自动填入识别码与密码、zr1 自动导入服务器、zrp1 自动同步配置中心偏好。"),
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
