use std::sync::{Arc, OnceLock};

use gpui::RenderImage;
use image::{Frame as ImageFrame, ImageBuffer, Rgba};
use smallvec::SmallVec;

/// Evaluates a cubic Bézier curve at parameter `t` in `[0, 1]`.
fn eval_cubic(p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), p3: (f32, f32), t: f32) -> (f32, f32) {
    let u = 1.0 - t;
    let uu = u * u;
    let tt = t * t;
    let x = uu * u * p0.0 + 3.0 * uu * t * p1.0 + 3.0 * u * tt * p2.0 + tt * t * p3.0;
    let y = uu * u * p0.1 + 3.0 * uu * t * p1.1 + 3.0 * u * tt * p2.1 + tt * t * p3.1;
    (x, y)
}

fn push_cubic(
    pts: &mut Vec<(f32, f32)>,
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    p3: (f32, f32),
    steps: usize,
) {
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        pts.push(eval_cubic(p0, p1, p2, p3, t));
    }
}

/// Ray-casting point-in-polygon test in 128×128 SVG design space.
fn point_in_poly(px: f32, py: f32, poly: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        let intersects = ((yi > py) != (yj > py))
            && (px < (xj - xi) * (py - yi) / (yj - yi + f32::EPSILON) + xi);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Builds the two vector polygons matching `res/zireael.svg` in 128×128 coordinates:
/// 1. Primary white soaring swallow (swept crescent wings + upper forked tail)
/// 2. Secondary emerald lower forked tail blade
fn build_swallow_polygons() -> (Vec<(f32, f32)>, Vec<(f32, f32)>) {
    const STEPS: usize = 24;

    let mut white = Vec::with_capacity(STEPS * 6 + 2);
    white.push((104.0, 33.0));
    push_cubic(&mut white, (104.0, 33.0), (86.0, 36.0), (72.0, 44.0), (60.0, 55.0), STEPS);
    push_cubic(&mut white, (60.0, 55.0), (53.0, 42.0), (41.0, 32.0), (25.0, 28.0), STEPS);
    push_cubic(&mut white, (25.0, 28.0), (32.0, 44.0), (41.0, 56.0), (53.0, 64.0), STEPS);
    white.push((26.0, 91.0));
    push_cubic(&mut white, (26.0, 91.0), (42.0, 84.0), (56.0, 76.0), (68.0, 67.0), STEPS);
    push_cubic(&mut white, (68.0, 67.0), (82.0, 56.0), (94.0, 45.0), (104.0, 33.0), STEPS);

    let mut emerald = Vec::with_capacity(STEPS * 2 + 1);
    emerald.push((88.0, 57.0));
    push_cubic(&mut emerald, (88.0, 57.0), (77.0, 67.0), (65.0, 77.0), (45.0, 102.0), STEPS);
    push_cubic(&mut emerald, (45.0, 102.0), (60.0, 93.0), (76.0, 80.0), (88.0, 57.0), STEPS);

    (white, emerald)
}

/// Signed distance to a rounded square centered at (64, 64) with half-size 64 and radius 28.
fn sd_squircle(x: f32, y: f32) -> f32 {
    let cx = (x - 64.0).abs() - (64.0 - 28.0);
    let cy = (y - 64.0).abs() - (64.0 - 28.0);
    cx.max(0.0).hypot(cy.max(0.0)) + cx.max(cy).min(0.0) - 28.0
}

/// Rasterizes the minimalist Zireael brand icon into an RGBA8 buffer of `size × size`
/// using 4×4 stratified supersampling (16× MSAA) directly from the `res/zireael.svg` geometry.
pub fn render_zireael_icon_rgba(size: u32) -> Vec<u8> {
    let (white_poly, emerald_poly) = build_swallow_polygons();
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let scale = 128.0 / size as f32;

    for py in 0..size {
        for px in 0..size {
            let mut acc_r = 0.0_f32;
            let mut acc_g = 0.0_f32;
            let mut acc_b = 0.0_f32;
            let mut acc_a = 0.0_f32;

            for sy in 0..4 {
                let y = (py as f32 + (sy as f32 + 0.5) * 0.25) * scale;
                for sx in 0..4 {
                    let x = (px as f32 + (sx as f32 + 0.5) * 0.25) * scale;
                    let d_bg = sd_squircle(x, y);
                    if d_bg > 0.0 {
                        continue;
                    }

                    // Pure porcelain-white vertical gradient (#FFFFFF -> #F4F4F5)
                    let t = (y / 128.0).clamp(0.0, 1.0);
                    let mut r = 255.0 + (244.0 - 255.0) * t;
                    let mut g = 255.0 + (244.0 - 255.0) * t;
                    let mut b = 255.0 + (245.0 - 255.0) * t;

                    // Subtle 1.5px hairline border (#18181B @ 9%)
                    if d_bg > -1.5 {
                        r += (24.0 - r) * 0.09;
                        g += (24.0 - g) * 0.09;
                        b += (27.0 - b) * 0.09;
                    }

                    if point_in_poly(x, y, &white_poly) {
                        r = 24.0;
                        g = 24.0;
                        b = 27.0;
                    } else if point_in_poly(x, y, &emerald_poly) {
                        r = 113.0;
                        g = 113.0;
                        b = 122.0;
                    }

                    acc_r += r;
                    acc_g += g;
                    acc_b += b;
                    acc_a += 1.0;
                }
            }

            if acc_a > 0.0 {
                let idx = ((py * size + px) * 4) as usize;
                rgba[idx] = (acc_r / acc_a).round().clamp(0.0, 255.0) as u8;
                rgba[idx + 1] = (acc_g / acc_a).round().clamp(0.0, 255.0) as u8;
                rgba[idx + 2] = (acc_b / acc_a).round().clamp(0.0, 255.0) as u8;
                rgba[idx + 3] = ((acc_a / 16.0) * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    rgba
}

/// Rasterizes the borderless full-bleed monochrome Zireael swallow glyph for the system tray
/// (`res/zireael-tray.svg`), adapting to light panels (ink black + silver gray) or dark panels
/// (snow white + muted silver).
pub fn render_zireael_tray_icon_rgba(size: u32, dark_panel: bool) -> Vec<u8> {
    let (primary_poly, tail_poly) = build_swallow_polygons();
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let scale = 128.0 / size as f32;
    let inv_zoom = 1.0 / 1.36_f32;
    let (pr, pg, pb) = if dark_panel {
        (244.0_f32, 244.0_f32, 245.0_f32)
    } else {
        (24.0_f32, 24.0_f32, 27.0_f32)
    };
    let (tr, tg, tb) = if dark_panel {
        (161.0_f32, 161.0_f32, 170.0_f32)
    } else {
        (113.0_f32, 113.0_f32, 122.0_f32)
    };

    for py in 0..size {
        for px in 0..size {
            let mut acc_r = 0.0_f32;
            let mut acc_g = 0.0_f32;
            let mut acc_b = 0.0_f32;
            let mut acc_a = 0.0_f32;

            for sy in 0..4 {
                let raw_y = (py as f32 + (sy as f32 + 0.5) * 0.25) * scale;
                let y = 64.0 + (raw_y - 64.0) * inv_zoom;
                for sx in 0..4 {
                    let raw_x = (px as f32 + (sx as f32 + 0.5) * 0.25) * scale;
                    let x = 64.0 + (raw_x - 64.0) * inv_zoom;

                    if point_in_poly(x, y, &primary_poly) {
                        acc_r += pr;
                        acc_g += pg;
                        acc_b += pb;
                        acc_a += 1.0;
                    } else if point_in_poly(x, y, &tail_poly) {
                        acc_r += tr;
                        acc_g += tg;
                        acc_b += tb;
                        acc_a += 1.0;
                    }
                }
            }

            if acc_a > 0.0 {
                let idx = ((py * size + px) * 4) as usize;
                rgba[idx] = (acc_r / acc_a).round().clamp(0.0, 255.0) as u8;
                rgba[idx + 1] = (acc_g / acc_a).round().clamp(0.0, 255.0) as u8;
                rgba[idx + 2] = (acc_b / acc_a).round().clamp(0.0, 255.0) as u8;
                rgba[idx + 3] = ((acc_a / 16.0) * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    rgba
}

/// Returns a cached 128×128 HiDPI GPUI `RenderImage` of the minimalist Zireael brand icon.
pub fn brand_icon_render_image() -> Arc<RenderImage> {
    static ICON: OnceLock<Arc<RenderImage>> = OnceLock::new();
    ICON.get_or_init(|| {
        const SIZE: u32 = 128;
        let mut bgra = render_zireael_icon_rgba(SIZE);
        for px in bgra.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        let img = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(SIZE, SIZE, bgra)
            .unwrap_or_else(|| ImageBuffer::new(SIZE, SIZE));
        let mut frames: SmallVec<[ImageFrame; 1]> = SmallVec::new();
        frames.push(ImageFrame::new(img));
        Arc::new(RenderImage::new(frames))
    })
    .clone()
}

/// Returns a cached 64×64 HiDPI GPUI `RenderImage` of the borderless monochrome swallow glyph,
/// suitable for compact headers (e.g. sidebar brand mark) without a box-in-box container.
pub fn brand_glyph_render_image(dark: bool) -> Arc<RenderImage> {
    static LIGHT_GLYPH: OnceLock<Arc<RenderImage>> = OnceLock::new();
    static DARK_GLYPH: OnceLock<Arc<RenderImage>> = OnceLock::new();
    let slot = if dark { &DARK_GLYPH } else { &LIGHT_GLYPH };
    slot.get_or_init(|| {
        const SIZE: u32 = 64;
        let mut bgra = render_zireael_tray_icon_rgba(SIZE, dark);
        for px in bgra.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        let img = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(SIZE, SIZE, bgra)
            .unwrap_or_else(|| ImageBuffer::new(SIZE, SIZE));
        let mut frames: SmallVec<[ImageFrame; 1]> = SmallVec::new();
        frames.push(ImageFrame::new(img));
        Arc::new(RenderImage::new(frames))
    })
    .clone()
}

#[cfg(test)]
mod tests {
    use super::{render_zireael_icon_rgba, render_zireael_tray_icon_rgba};

    #[test]
    fn renders_clean_monochrome_ink_and_porcelain_icon() {
        let rgba = render_zireael_icon_rgba(64);
        assert_eq!(rgba.len(), 64 * 64 * 4);
        assert_eq!(rgba[3], 0);
        let has_porcelain = rgba
            .chunks_exact(4)
            .any(|p| p[3] == 255 && p[0] > 240 && p[1] > 240 && p[2] > 240);
        let has_ink = rgba
            .chunks_exact(4)
            .any(|p| p[3] == 255 && p[0] < 32 && p[1] < 32 && p[2] < 35);
        let has_silver_gray = rgba
            .chunks_exact(4)
            .any(|p| p[3] == 255 && p[0] > 100 && p[0] < 130 && p[1] > 100 && p[1] < 130);
        assert!(has_porcelain);
        assert!(has_ink);
        assert!(has_silver_gray);
    }

    #[test]
    fn renders_borderless_monochrome_tray_glyph_for_light_and_dark() {
        let light = render_zireael_tray_icon_rgba(64, false);
        let dark = render_zireael_tray_icon_rgba(64, true);
        assert_eq!(light[3], 0);
        assert_eq!(dark[3], 0);
        assert!(light.chunks_exact(4).any(|p| p[3] == 255 && p[0] < 32 && p[1] < 32));
        assert!(dark.chunks_exact(4).any(|p| p[3] == 255 && p[0] > 235 && p[1] > 235));
    }
}
