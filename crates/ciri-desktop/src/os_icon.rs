use std::sync::{Arc, OnceLock};

use gpui::RenderImage;
use image::{Frame as ImageFrame, ImageBuffer, Rgba};
use smallvec::SmallVec;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OsKind {
    Windows,
    Linux,
    MacOs,
    Unknown,
}

impl OsKind {
    pub fn current() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(target_os = "linux")]
        {
            Self::Linux
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            Self::Unknown
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Linux => "linux",
            Self::MacOs => "macos",
            Self::Unknown => "",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Windows => "Windows",
            Self::Linux => "Linux",
            Self::MacOs => "macOS",
            Self::Unknown => "设备",
        }
    }

    pub fn from_hint(s: &str) -> Option<Self> {
        let lower = s.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return None;
        }
        if lower.contains("win") {
            Some(Self::Windows)
        } else if lower.contains("mac") || lower.contains("darwin") || lower.contains("osx") {
            Some(Self::MacOs)
        } else if lower.contains("linux")
            || lower.contains("fedora")
            || lower.contains("ubuntu")
            || lower.contains("debian")
            || lower.contains("arch")
            || lower.contains("manjaro")
            || lower.contains("opensuse")
            || lower.contains("nixos")
            || lower.contains("kde")
            || lower.contains("gnome")
        {
            Some(Self::Linux)
        } else {
            None
        }
    }

    /// Infers the OS for any device using explicit metadata first, then self-device match,
    /// then common hostname naming conventions (e.g. `DESKTOP-*` / `LAPTOP-*` -> Windows,
    /// `MacBook*` / `iMac*` -> macOS).
    pub fn detect(os_hint: &str, name: &str, peer_id: &str, self_device_id: &str) -> Self {
        if let Some(k) = Self::from_hint(os_hint) {
            return k;
        }
        let norm_peer = ciri_access::normalize_device_id(peer_id);
        let norm_self = ciri_access::normalize_device_id(self_device_id);
        if !norm_peer.is_empty() && norm_peer == norm_self {
            return Self::current();
        }
        let lower = name.trim().to_ascii_lowercase();
        if lower == "本机" || lower == "localhost" {
            return Self::current();
        }
        if lower.starts_with("desktop-")
            || lower.starts_with("laptop-")
            || lower.starts_with("win-")
            || lower.starts_with("win10")
            || lower.starts_with("win11")
            || lower.contains("windows")
        {
            return Self::Windows;
        }
        if lower.contains("macbook")
            || lower.contains("imac")
            || lower.contains("mac-mini")
            || lower.contains("macmini")
            || lower.contains("mac-studio")
            || lower.contains("macos")
            || lower.starts_with("mac-")
        {
            return Self::MacOs;
        }
        if let Some(k) = Self::from_hint(&lower) {
            return k;
        }
        Self::Unknown
    }

    /// Infers remote host OS from stream descriptor `mapping_id` (e.g. `\\.\DISPLAY1` -> Windows,
    /// DRM connector names `eDP-1` / `DP-1` / `HDMI-A-1` -> Linux).
    pub fn from_stream_mapping(mapping_id: &str) -> Option<Self> {
        let m = mapping_id.trim();
        if m.starts_with(r"\\.\DISPLAY") || m.to_ascii_uppercase().starts_with("DISPLAY") {
            return Some(Self::Windows);
        }
        if m.starts_with("eDP-")
            || m.starts_with("DP-")
            || m.starts_with("HDMI-")
            || m.starts_with("VGA-")
            || m.starts_with("DVI-")
            || m.starts_with("pw-")
        {
            return Some(Self::Linux);
        }
        if m.contains("Built-in") || m.contains("Color LCD") || m.contains("Retina") {
            return Some(Self::MacOs);
        }
        None
    }
}

/// Returns a cached, 2× supersampled art-style `RenderImage` badge for the given OS.
pub fn os_icon_render_image(kind: OsKind, dark: bool) -> Arc<RenderImage> {
    static WIN_L: OnceLock<Arc<RenderImage>> = OnceLock::new();
    static WIN_D: OnceLock<Arc<RenderImage>> = OnceLock::new();
    static LIN_L: OnceLock<Arc<RenderImage>> = OnceLock::new();
    static LIN_D: OnceLock<Arc<RenderImage>> = OnceLock::new();
    static MAC_L: OnceLock<Arc<RenderImage>> = OnceLock::new();
    static MAC_D: OnceLock<Arc<RenderImage>> = OnceLock::new();
    static UNK_L: OnceLock<Arc<RenderImage>> = OnceLock::new();
    static UNK_D: OnceLock<Arc<RenderImage>> = OnceLock::new();

    let slot = match (kind, dark) {
        (OsKind::Windows, false) => &WIN_L,
        (OsKind::Windows, true) => &WIN_D,
        (OsKind::Linux, false) => &LIN_L,
        (OsKind::Linux, true) => &LIN_D,
        (OsKind::MacOs, false) => &MAC_L,
        (OsKind::MacOs, true) => &MAC_D,
        (OsKind::Unknown, false) => &UNK_L,
        (OsKind::Unknown, true) => &UNK_D,
    };
    Arc::clone(slot.get_or_init(|| rasterize_os_badge(kind, dark)))
}

fn sd_round_rect(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hx - r);
    let qy = (py - cy).abs() - (hy - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

fn sd_circle(px: f32, py: f32, cx: f32, cy: f32, r: f32) -> f32 {
    (px - cx).hypot(py - cy) - r
}

fn sd_ellipse(px: f32, py: f32, cx: f32, cy: f32, rx: f32, ry: f32) -> f32 {
    let nx = (px - cx) / rx;
    let ny = (py - cy) / ry;
    (nx.hypot(ny) - 1.0) * rx.min(ry)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

fn blend_rgba(dst: [f32; 4], src: [f32; 4]) -> [f32; 4] {
    let sa = src[3].clamp(0.0, 1.0);
    let da = dst[3].clamp(0.0, 1.0);
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 1e-6 {
        return [0.0; 4];
    }
    [
        (src[0] * sa + dst[0] * da * (1.0 - sa)) / out_a,
        (src[1] * sa + dst[1] * da * (1.0 - sa)) / out_a,
        (src[2] * sa + dst[2] * da * (1.0 - sa)) / out_a,
        out_a,
    ]
}

fn cov(sd: f32) -> f32 {
    (0.5 - sd * 0.85).clamp(0.0, 1.0)
}

fn sample_windows(x: f32, y: f32, dark: bool) -> [f32; 4] {
    let t = ((x + y) / 256.0).clamp(0.0, 1.0);
    // Art gradient: vibrant azure -> royal cobalt
    let bg = if dark {
        [
            lerp(30.0, 14.0, t),
            lerp(136.0, 74.0, t),
            lerp(229.0, 186.0, t),
            1.0,
        ]
    } else {
        [
            lerp(56.0, 29.0, t),
            lerp(189.0, 99.0, t),
            lerp(248.0, 237.0, t),
            1.0,
        ]
    };
    let mut col = bg;

    // Soft radial top-left art glow
    let glow_d = (x - 32.0).hypot(y - 24.0) / 96.0;
    let glow_a = (1.0 - glow_d).clamp(0.0, 1.0).powi(2) * 0.28;
    col = blend_rgba(col, [255.0, 255.0, 255.0, glow_a]);

    // 4 crisp Windows 11 rounded glass panes
    let panes = [
        (45.5, 45.5, 15.0, 15.0, 4.5, 0.98),
        (82.5, 45.5, 15.0, 15.0, 4.5, 0.92),
        (45.5, 82.5, 15.0, 15.0, 4.5, 0.92),
        (82.5, 82.5, 15.0, 15.0, 4.5, 0.84),
    ];
    for (cx, cy, hx, hy, r, alpha) in panes {
        let a = cov(sd_round_rect(x, y, cx, cy, hx, hy, r)) * alpha;
        if a > 0.0 {
            col = blend_rgba(col, [255.0, 255.0, 255.0, a]);
        }
    }
    col
}

fn sample_linux(x: f32, y: f32, dark: bool) -> [f32; 4] {
    let t = ((x + y) / 256.0).clamp(0.0, 1.0);
    // Warm amber-terracotta artisan palette (contrasts crisply with dark Tux silhouette)
    let bg = if dark {
        [
            lerp(217.0, 180.0, t),
            lerp(119.0, 83.0, t),
            lerp(6.0, 9.0, t),
            1.0,
        ]
    } else {
        [
            lerp(251.0, 234.0, t),
            lerp(191.0, 128.0, t),
            lerp(36.0, 20.0, t),
            1.0,
        ]
    };
    let mut col = bg;

    // Soft top highlight
    let glow_d = (x - 40.0).hypot(y - 24.0) / 92.0;
    let glow_a = (1.0 - glow_d).clamp(0.0, 1.0).powi(2) * 0.25;
    col = blend_rgba(col, [255.0, 250.0, 235.0, glow_a]);

    // Stylised Tux penguin art silhouette
    let body = sd_ellipse(x, y, 64.0, 74.0, 29.0, 31.0);
    let head = sd_circle(x, y, 64.0, 42.0, 20.0);
    let flipper_l = sd_ellipse(x, y, 36.0, 73.0, 9.5, 19.0);
    let flipper_r = sd_ellipse(x, y, 92.0, 73.0, 9.5, 19.0);
    let tux = body.min(head).min(flipper_l).min(flipper_r);
    let tux_a = cov(tux);
    if tux_a > 0.0 {
        col = blend_rgba(col, [24.0, 27.0, 34.0, tux_a]);
    }

    // Snow-white belly
    let belly = sd_ellipse(x, y, 64.0, 78.0, 18.5, 22.0);
    let belly_a = cov(belly);
    if belly_a > 0.0 {
        col = blend_rgba(col, [250.0, 250.0, 252.0, belly_a]);
    }

    // Eyes (white sclera + dark pupils)
    let eye_l = sd_ellipse(x, y, 56.5, 40.0, 4.4, 5.2);
    let eye_r = sd_ellipse(x, y, 71.5, 40.0, 4.4, 5.2);
    let eyes_a = cov(eye_l.min(eye_r));
    if eyes_a > 0.0 {
        col = blend_rgba(col, [255.0, 255.0, 255.0, eyes_a]);
    }
    let pup_l = sd_circle(x, y, 57.5, 40.5, 2.2);
    let pup_r = sd_circle(x, y, 70.5, 40.5, 2.2);
    let pup_a = cov(pup_l.min(pup_r));
    if pup_a > 0.0 {
        col = blend_rgba(col, [20.0, 22.0, 28.0, pup_a]);
    }

    // Warm golden beak & feet
    let beak = sd_ellipse(x, y, 64.0, 49.5, 7.5, 4.6);
    let foot_l = sd_ellipse(x, y, 51.0, 102.0, 11.5, 5.5);
    let foot_r = sd_ellipse(x, y, 77.0, 102.0, 11.5, 5.5);
    let accent_a = cov(beak.min(foot_l).min(foot_r));
    if accent_a > 0.0 {
        col = blend_rgba(col, [251.0, 146.0, 60.0, accent_a]);
    }
    col
}

fn sample_macos(x: f32, y: f32, dark: bool) -> [f32; 4] {
    let t = ((x + y) / 256.0).clamp(0.0, 1.0);
    // Sleek graphite-indigo titanium gradient
    let bg = if dark {
        [
            lerp(55.0, 30.0, t),
            lerp(65.0, 41.0, t),
            lerp(81.0, 59.0, t),
            1.0,
        ]
    } else {
        [
            lerp(71.0, 30.0, t),
            lerp(85.0, 41.0, t),
            lerp(105.0, 59.0, t),
            1.0,
        ]
    };
    let mut col = bg;

    let glow_d = (x - 36.0).hypot(y - 26.0) / 96.0;
    let glow_a = (1.0 - glow_d).clamp(0.0, 1.0).powi(2) * 0.24;
    col = blend_rgba(col, [226.0, 232.0, 240.0, glow_a]);

    // Minimalist geometric Apple silhouette (two overlapping lobes + bottom curve - bite + leaf)
    let lobe_l = sd_ellipse(x, y, 53.0, 72.0, 20.5, 27.0);
    let lobe_r = sd_ellipse(x, y, 75.0, 72.0, 20.5, 27.0);
    let apple_raw = lobe_l.min(lobe_r);
    let bite = sd_circle(x, y, 93.0, 68.0, 14.5);
    let apple = apple_raw.max(-bite);

    // Rotated leaf above top notch
    let lx = x - 67.5;
    let ly = y - 35.5;
    let rx = lx * 0.78 - ly * 0.62;
    let ry = lx * 0.62 + ly * 0.78;
    let leaf = sd_ellipse(rx, ry, 0.0, 0.0, 9.5, 5.2);

    let mark_a = cov(apple.min(leaf));
    if mark_a > 0.0 {
        col = blend_rgba(col, [248.0, 250.0, 252.0, mark_a]);
    }
    col
}

fn sample_unknown(x: f32, y: f32, dark: bool) -> [f32; 4] {
    let t = ((x + y) / 256.0).clamp(0.0, 1.0);
    let bg = if dark {
        [
            lerp(51.0, 39.0, t),
            lerp(65.0, 48.0, t),
            lerp(85.0, 66.0, t),
            1.0,
        ]
    } else {
        [
            lerp(148.0, 100.0, t),
            lerp(163.0, 116.0, t),
            lerp(184.0, 139.0, t),
            1.0,
        ]
    };
    let mut col = bg;
    let outer = sd_round_rect(x, y, 64.0, 58.0, 30.0, 21.0, 6.0);
    let inner = sd_round_rect(x, y, 64.0, 58.0, 23.0, 14.5, 2.5);
    let frame = outer.max(-inner);
    let stand = sd_round_rect(x, y, 64.0, 86.0, 4.5, 7.0, 2.0);
    let base = sd_round_rect(x, y, 64.0, 94.0, 17.0, 3.5, 2.0);
    let a = cov(frame.min(stand).min(base));
    if a > 0.0 {
        col = blend_rgba(col, [255.0, 255.0, 255.0, a * 0.94]);
    }
    col
}

fn rasterize_os_badge(kind: OsKind, dark: bool) -> Arc<RenderImage> {
    const DIM: u32 = 80;
    const SCALE: f32 = 128.0 / (DIM as f32);
    let mut bgra = vec![0u8; (DIM * DIM * 4) as usize];

    for py in 0..DIM {
        for px in 0..DIM {
            let mut acc = [0.0f32; 4];
            for sy in 0..2 {
                for sx in 0..2 {
                    let x = (px as f32 + (sx as f32 + 0.5) * 0.5) * SCALE;
                    let y = (py as f32 + (sy as f32 + 0.5) * 0.5) * SCALE;
                    let sd = sd_round_rect(x, y, 64.0, 64.0, 62.0, 62.0, 28.0);
                    let mask = cov(sd);
                    if mask > 0.0 {
                        let c = match kind {
                            OsKind::Windows => sample_windows(x, y, dark),
                            OsKind::Linux => sample_linux(x, y, dark),
                            OsKind::MacOs => sample_macos(x, y, dark),
                            OsKind::Unknown => sample_unknown(x, y, dark),
                        };
                        let a = c[3] * mask;
                        acc[0] += c[0] * a;
                        acc[1] += c[1] * a;
                        acc[2] += c[2] * a;
                        acc[3] += a;
                    }
                }
            }
            let a = (acc[3] * 0.25).clamp(0.0, 1.0);
            let off = ((py * DIM + px) * 4) as usize;
            if a > 1e-5 {
                let inv = 0.25 / a;
                let r = (acc[0] * inv).round().clamp(0.0, 255.0) as u8;
                let g = (acc[1] * inv).round().clamp(0.0, 255.0) as u8;
                let b = (acc[2] * inv).round().clamp(0.0, 255.0) as u8;
                let alpha = (a * 255.0).round().clamp(0.0, 255.0) as u8;
                // GPUI RenderImage expects BGRA byte order.
                bgra[off] = b;
                bgra[off + 1] = g;
                bgra[off + 2] = r;
                bgra[off + 3] = alpha;
            }
        }
    }

    let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
        ImageBuffer::from_raw(DIM, DIM, bgra).expect("valid os icon dimensions");
    let mut frames: SmallVec<[ImageFrame; 1]> = SmallVec::new();
    frames.push(ImageFrame::new(img));
    Arc::new(RenderImage::new(frames))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_os_from_explicit_hint_hostname_and_stream_mapping() {
        assert_eq!(
            OsKind::detect("windows", "any", "123", "999"),
            OsKind::Windows
        );
        assert_eq!(
            OsKind::detect("", "DESKTOP-F4KMHLJ", "688575789", "458324054"),
            OsKind::Windows
        );
        assert_eq!(
            OsKind::detect("", "MacBook-Pro", "111222333", "458324054"),
            OsKind::MacOs
        );
        assert_eq!(
            OsKind::detect("", "fedora-workstation", "111222333", "458324054"),
            OsKind::Linux
        );
        assert_eq!(
            OsKind::detect("", "本机", "458324054", "458324054"),
            OsKind::current()
        );
        assert_eq!(
            OsKind::from_stream_mapping(r"\\.\DISPLAY1"),
            Some(OsKind::Windows)
        );
        assert_eq!(OsKind::from_stream_mapping("eDP-1"), Some(OsKind::Linux));
    }

    #[test]
    fn renders_all_os_badges_cleanly() {
        for kind in [
            OsKind::Windows,
            OsKind::Linux,
            OsKind::MacOs,
            OsKind::Unknown,
        ] {
            let light = os_icon_render_image(kind, false);
            let dark = os_icon_render_image(kind, true);
            assert!(Arc::ptr_eq(&light, &os_icon_render_image(kind, false)));
            assert!(Arc::ptr_eq(&dark, &os_icon_render_image(kind, true)));
        }
    }
}
