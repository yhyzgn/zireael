use std::io::Cursor;
use std::path::Path;

use anyhow::{Context, Result, bail};
use image::{DynamicImage, ImageFormat};
use liora_components::{QrCode, QrEcLevel};

use crate::storage::{
    PreferencesConfigShare, ServerConfigShare, decode_preferences_config_code,
    decode_server_config_code, format_device_id_input,
};

/// Which domain a QR code modal is displaying or targeting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QrShareKind {
    DeviceId,
    ServerConfig,
    PreferencesConfig,
}

impl QrShareKind {
    pub fn title(self) -> &'static str {
        match self {
            Self::DeviceId => "设备识别码二维码",
            Self::ServerConfig => "服务器配置二维码",
            Self::PreferencesConfig => "配置中心偏好二维码",
        }
    }

    pub fn scan_title(self) -> &'static str {
        match self {
            Self::DeviceId => "识别设备识别码二维码",
            Self::ServerConfig => "识别服务器配置二维码",
            Self::PreferencesConfig => "识别配置中心二维码",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::DeviceId => "扫码或识别后将自动填入远端机器识别码（内容与剪贴板一致）",
            Self::ServerConfig => "内置 zr1 编码，扫码或识别后自动导入服务器地址与共享密钥",
            Self::PreferencesConfig => {
                "内置 zrp1 编码，跨设备同步外观、画质与权限偏好（不含本机识别码与密码）"
            }
        }
    }

    pub fn file_stem(self) -> &'static str {
        match self {
            Self::DeviceId => "zireael-device-id-qr",
            Self::ServerConfig => "zireael-server-config-qr",
            Self::PreferencesConfig => "zireael-preferences-qr",
        }
    }
}

/// Unified parsed payload from either a QR code or clipboard text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParsedQrPayload {
    DeviceId(String),
    ServerConfig(ServerConfigShare),
    PreferencesConfig(PreferencesConfigShare),
}

/// Parses a QR/clipboard payload into a strongly typed Zireael artifact.
pub fn parse_qr_payload(raw: &str) -> Result<ParsedQrPayload> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("二维码内容为空");
    }
    if trimmed.starts_with("zr1:") {
        return Ok(ParsedQrPayload::ServerConfig(decode_server_config_code(
            trimmed,
        )?));
    }
    if trimmed.starts_with("zrp1:") {
        return Ok(ParsedQrPayload::PreferencesConfig(
            decode_preferences_config_code(trimmed)?,
        ));
    }
    if let Some(id) = parse_device_id_payload(trimmed) {
        return Ok(ParsedQrPayload::DeviceId(id));
    }
    bail!("未能识别为飞燕设备识别码、服务器配置码（zr1:）或偏好配置码（zrp1:）")
}

fn parse_device_id_payload(trimmed: &str) -> Option<String> {
    let compact: String = trimmed
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    if compact.len() == 9 && compact.bytes().all(|b| b.is_ascii_digit()) {
        return Some(format_device_id_input(&compact));
    }
    if (3..=48).contains(&trimmed.len())
        && !trimmed.contains(':')
        && !trimmed.contains('/')
        && !trimmed.contains('{')
        && !trimmed.contains('\n')
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Some(trimmed.to_owned());
    }
    None
}

/// Renders a high-contrast 512×512 PNG QR code for clipboard image copy or file export.
pub fn render_qr_png_bytes(payload: &str) -> Result<Vec<u8>> {
    let rgba = QrCode::render_image(
        payload,
        512,
        4,
        [24, 24, 27, 255],
        [255, 255, 255, 255],
        QrEcLevel::Medium,
    )
    .map_err(|err| anyhow::anyhow!("生成二维码图片失败: {err:?}"))?;
    let mut buf = Vec::new();
    DynamicImage::ImageRgba8(rgba)
        .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
        .context("编码二维码 PNG 失败")?;
    Ok(buf)
}

/// Decodes the first QR code found in an in-memory PNG/JPEG/WebP image buffer.
pub fn decode_qr_from_bytes(bytes: &[u8]) -> Result<String> {
    let decoded = QrCode::decode_bytes(bytes)
        .map_err(|err| anyhow::anyhow!("未能从图片中识别到有效二维码: {err:?}"))?;
    decoded
        .into_iter()
        .next()
        .map(|d| d.content.to_string())
        .ok_or_else(|| anyhow::anyhow!("图片中未检测到二维码"))
}

/// Decodes the first QR code found in an image file on disk.
pub fn decode_qr_from_file(path: &Path) -> Result<String> {
    let decoded = QrCode::decode_file(path)
        .map_err(|err| anyhow::anyhow!("未能从图片文件中识别到有效二维码: {err:?}"))?;
    decoded
        .into_iter()
        .next()
        .map(|d| d.content.to_string())
        .ok_or_else(|| anyhow::anyhow!("图片文件中未检测到二维码"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{
        AppSettings, encode_preferences_config_code, encode_server_config_code,
    };

    #[test]
    fn qr_png_roundtrips_all_three_zireael_payload_types() {
        // 1. Device ID
        let id_png = render_qr_png_bytes("688 575 789").expect("render device id qr");
        let id_text = decode_qr_from_bytes(&id_png).expect("decode device id qr");
        assert_eq!(
            parse_qr_payload(&id_text).unwrap(),
            ParsedQrPayload::DeviceId("688 575 789".into())
        );

        // 2. Server Config (zr1:)
        let srv_code = encode_server_config_code(
            "10.10.0.89:21116",
            "10.10.0.89:21117",
            "RCAk3+nz556ZC+k8rnX1wopRsCnthla7uoThkoWbHzY=",
            true,
        )
        .expect("encode server");
        let srv_png = render_qr_png_bytes(&srv_code).expect("render server qr");
        let srv_text = decode_qr_from_bytes(&srv_png).expect("decode server qr");
        match parse_qr_payload(&srv_text).unwrap() {
            ParsedQrPayload::ServerConfig(s) => {
                assert_eq!(s.s, "10.10.0.89:21116");
                assert_eq!(s.r, "10.10.0.89:21117");
                assert_eq!(s.k, "RCAk3+nz556ZC+k8rnX1wopRsCnthla7uoThkoWbHzY=");
                assert!(s.p);
            }
            other => panic!("expected ServerConfig, got {other:?}"),
        }

        // 3. Preferences Config (zrp1:)
        let mut settings = AppSettings::load_or_init();
        settings.theme_mode = "dark".into();
        settings.default_quality = 3;
        settings.max_fps = 60;
        settings.allow_port_forward = true;
        settings.privacy_custom_text = "自定义隐私提示".into();
        let prefs_code = encode_preferences_config_code(&settings).expect("encode prefs");
        assert!(prefs_code.starts_with("zrp1:"));
        let prefs_png = render_qr_png_bytes(&prefs_code).expect("render prefs qr");
        let prefs_text = decode_qr_from_bytes(&prefs_png).expect("decode prefs qr");
        match parse_qr_payload(&prefs_text).unwrap() {
            ParsedQrPayload::PreferencesConfig(p) => {
                let mut target = AppSettings::load_or_init();
                let orig_id = target.device_id.clone();
                p.apply_to(&mut target);
                assert_eq!(target.device_id, orig_id);
                assert_eq!(target.theme_mode, "dark");
                assert!(target.dark_theme);
                assert_eq!(target.default_quality, 3);
                assert_eq!(target.max_fps, 60);
                assert!(target.allow_port_forward);
                assert_eq!(target.privacy_custom_text, "自定义隐私提示");
            }
            other => panic!("expected PreferencesConfig, got {other:?}"),
        }
    }
}
