use std::io::Cursor;
use std::path::Path;

use anyhow::{Context, Result, bail};
use image::{DynamicImage, ImageFormat, RgbaImage};
use liora_components::{QrCode, QrEcLevel};

use crate::brand_icon::render_zireael_icon_rgba;
use crate::storage::{
    ConnectConfigShare, PreferencesConfigShare, ServerConfigShare, decode_connect_config_code,
    decode_preferences_config_code, decode_server_config_code, format_device_id_input,
};

/// Which domain a QR code modal is displaying or targeting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QrShareKind {
    Connect,
    ServerConfig,
    PreferencesConfig,
}

impl QrShareKind {
    pub fn title(self) -> &'static str {
        match self {
            Self::Connect => "本机连接二维码",
            Self::ServerConfig => "服务器配置二维码",
            Self::PreferencesConfig => "配置中心偏好二维码",
        }
    }

    pub fn scan_title(self) -> &'static str {
        match self {
            Self::Connect => "识别连接二维码",
            Self::ServerConfig => "识别服务器配置二维码",
            Self::PreferencesConfig => "识别配置中心二维码",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::Connect => "可切换携带临时密码、固定密码或仅识别码（剪贴板与二维码完全一致）",
            Self::ServerConfig => "内置 zr1 编码，扫码或识别后自动导入服务器地址与共享密钥",
            Self::PreferencesConfig => {
                "内置 zrp1 编码，跨设备同步外观、画质与权限偏好（不含本机识别码与密码）"
            }
        }
    }

    pub fn file_stem(self) -> &'static str {
        match self {
            Self::Connect => "zireael-connect-qr",
            Self::ServerConfig => "zireael-server-config-qr",
            Self::PreferencesConfig => "zireael-preferences-qr",
        }
    }
}

/// Password inclusion mode for the Remote Control connection QR code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectQrPasswordMode {
    Temp,
    Fixed,
    IdOnly,
}

/// Unified parsed payload from either a QR code or clipboard text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParsedQrPayload {
    DeviceId(String),
    ConnectConfig(ConnectConfigShare),
    ServerConfig(ServerConfigShare),
    PreferencesConfig(PreferencesConfigShare),
}

/// Parses a QR/clipboard payload into a strongly typed Zireael artifact.
pub fn parse_qr_payload(raw: &str) -> Result<ParsedQrPayload> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("二维码内容为空");
    }
    if trimmed.starts_with("zrc1:") {
        return Ok(ParsedQrPayload::ConnectConfig(decode_connect_config_code(
            trimmed,
        )?));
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
    bail!("未能识别为飞燕连接码（zrc1:）、设备识别码、服务器配置码（zr1:）或偏好配置码（zrp1:）")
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

/// Renders a high-contrast 512×512 PNG QR code (High EC 30%) with the Zireael brand icon
/// cleanly embedded on a rounded white badge at the center.
pub fn render_qr_png_bytes(payload: &str) -> Result<Vec<u8>> {
    let mut rgba = QrCode::render_image(
        payload,
        512,
        4,
        [24, 24, 27, 255],
        [255, 255, 255, 255],
        QrEcLevel::High,
    )
    .map_err(|err| anyhow::anyhow!("生成二维码图片失败: {err:?}"))?;

    composite_center_brand_logo(&mut rgba);

    let mut buf = Vec::new();
    DynamicImage::ImageRgba8(rgba)
        .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
        .context("编码二维码 PNG 失败")?;
    Ok(buf)
}

/// Composites a crisp rounded white halo + Zireael brand icon into the center of a QR image
/// (~19% width, ~3.6% area — well within `QrEcLevel::High`'s 30% error recovery budget).
fn composite_center_brand_logo(qr: &mut RgbaImage) {
    let qr_w = qr.width();
    let qr_h = qr.height();
    let min_dim = qr_w.min(qr_h);
    let badge_sz = ((min_dim as f32) * 0.21).round() as u32;
    let icon_sz = ((min_dim as f32) * 0.17).round() as u32;
    if badge_sz < 16 || icon_sz < 12 {
        return;
    }

    // 1. Draw rounded white halo pad so the brand icon never collides with adjacent QR modules.
    let bx0 = (qr_w - badge_sz) / 2;
    let by0 = (qr_h - badge_sz) / 2;
    let half = badge_sz as f32 * 0.5;
    let radius = badge_sz as f32 * 0.22;
    for dy in 0..badge_sz {
        for dx in 0..badge_sz {
            let cx = (dx as f32 + 0.5 - half).abs() - (half - radius);
            let cy = (dy as f32 + 0.5 - half).abs() - (half - radius);
            let sd = cx.max(0.0).hypot(cy.max(0.0)) + cx.max(cy).min(0.0) - radius;
            if sd <= 0.5 {
                let alpha = (0.5 - sd).clamp(0.0, 1.0);
                let px = qr.get_pixel_mut(bx0 + dx, by0 + dy);
                for c in 0..3 {
                    px.0[c] = ((px.0[c] as f32) * (1.0 - alpha) + 255.0 * alpha)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                }
                px.0[3] = 255;
            }
        }
    }

    // 2. Alpha-blend the crisp Zireael brand icon centered inside the halo.
    let logo_rgba = render_zireael_icon_rgba(icon_sz);
    let ix0 = (qr_w - icon_sz) / 2;
    let iy0 = (qr_h - icon_sz) / 2;
    for dy in 0..icon_sz {
        for dx in 0..icon_sz {
            let src_idx = ((dy * icon_sz + dx) * 4) as usize;
            let sa = logo_rgba[src_idx + 3] as f32 / 255.0;
            if sa <= 0.001 {
                continue;
            }
            let dst = qr.get_pixel_mut(ix0 + dx, iy0 + dy);
            for c in 0..3 {
                let sr = logo_rgba[src_idx + c] as f32;
                let dr = dst.0[c] as f32;
                dst.0[c] = (sr * sa + dr * (1.0 - sa)).round().clamp(0.0, 255.0) as u8;
            }
            dst.0[3] = 255;
        }
    }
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
        AppSettings, ConnectConfigShare, encode_connect_config_code,
        encode_preferences_config_code, encode_server_config_code,
    };

    #[test]
    fn logo_embedded_qr_png_roundtrips_all_four_zireael_payload_types() {
        // 1. Plain Device ID
        let id_png = render_qr_png_bytes("688 575 789").expect("render device id qr");
        let id_text = decode_qr_from_bytes(&id_png).expect("decode device id qr");
        assert_eq!(
            parse_qr_payload(&id_text).unwrap(),
            ParsedQrPayload::DeviceId("688 575 789".into())
        );

        // 2. Full Connect Package (zrc1:) with temp password + server coords
        let conn_code = encode_connect_config_code(&ConnectConfigShare {
            v: 1,
            id: "688575789".into(),
            pw: "k7m9px".into(),
            pm: "temp".into(),
            n: "Workstation".into(),
            os: "linux".into(),
            s: "10.10.0.89:21116".into(),
            r: "10.10.0.89:21117".into(),
            k: "RCAk3+nz556ZC+k8rnX1wopRsCnthla7uoThkoWbHzY=".into(),
            p: true,
        })
        .expect("encode connect");
        assert!(conn_code.starts_with("zrc1:"));
        let conn_png = render_qr_png_bytes(&conn_code).expect("render connect qr");
        let conn_text = decode_qr_from_bytes(&conn_png).expect("decode connect qr");
        match parse_qr_payload(&conn_text).unwrap() {
            ParsedQrPayload::ConnectConfig(c) => {
                assert_eq!(c.id, "688575789");
                assert_eq!(c.pw, "k7m9px");
                assert_eq!(c.pm, "temp");
                assert_eq!(c.n, "Workstation");
                assert_eq!(c.s, "10.10.0.89:21116");
                assert_eq!(c.r, "10.10.0.89:21117");
                assert!(c.p);
            }
            other => panic!("expected ConnectConfig, got {other:?}"),
        }

        // 3. Server Config (zr1:)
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

        // 4. Preferences Config (zrp1:)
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
