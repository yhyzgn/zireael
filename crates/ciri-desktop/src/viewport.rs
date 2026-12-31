#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FitMode {
    Fit,
    Actual,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Computes the rendered video rectangle. In `FitMode::Actual`, renders at true `1:1` pixel size
/// and glides smoothly across `(pan_x_frac, pan_y_frac)` in `[0.0, 1.0]` when the remote display
/// exceeds the local canvas, so every pixel of a 4K monitor is reachable at razor-sharp 1:1.
pub fn compute_display_rect_with_pan(
    canvas_w: f32,
    canvas_h: f32,
    src_w: u32,
    src_h: u32,
    fit_mode: FitMode,
    pan_x_frac: f32,
    pan_y_frac: f32,
) -> RectF {
    if canvas_w <= 0.0 || canvas_h <= 0.0 || src_w == 0 || src_h == 0 {
        return RectF {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        };
    }
    let sw = src_w as f32;
    let sh = src_h as f32;
    match fit_mode {
        FitMode::Fit => {
            let scale = (canvas_w / sw).min(canvas_h / sh);
            let w = (sw * scale).max(1.0);
            let h = (sh * scale).max(1.0);
            RectF {
                x: (canvas_w - w) * 0.5,
                y: (canvas_h - h) * 0.5,
                w,
                h,
            }
        }
        FitMode::Actual => {
            let px = pan_x_frac.clamp(0.0, 1.0);
            let py = pan_y_frac.clamp(0.0, 1.0);
            let x = if sw > canvas_w {
                -(sw - canvas_w) * px
            } else {
                (canvas_w - sw) * 0.5
            };
            let y = if sh > canvas_h {
                -(sh - canvas_h) * py
            } else {
                (canvas_h - sh) * 0.5
            };
            RectF { x, y, w: sw, h: sh }
        }
    }
}

/// Computes normalized cursor fraction `(0.0..=1.0, 0.0..=1.0)` inside the video canvas.
pub fn canvas_cursor_frac(
    win_x: f32,
    win_y: f32,
    canvas_origin_x: f32,
    canvas_origin_y: f32,
    canvas_w: f32,
    canvas_h: f32,
) -> Option<(f32, f32)> {
    if canvas_w <= 0.0 || canvas_h <= 0.0 {
        return None;
    }
    let lx = win_x - canvas_origin_x;
    let ly = win_y - canvas_origin_y;
    if lx < 0.0 || ly < 0.0 || lx > canvas_w || ly > canvas_h {
        return None;
    }
    Some(((lx / canvas_w).clamp(0.0, 1.0), (ly / canvas_h).clamp(0.0, 1.0)))
}

/// Maps window-space cursor coordinates `win_pos` to remote monitor physical coordinates.
/// Returns `None` if the pointer is outside the rendered letterbox area.
pub fn map_pointer_in_viewport(
    win_pos: (f32, f32),
    canvas: RectF,
    src_size: (u32, u32),
    fit_mode: FitMode,
    pan_frac: (f32, f32),
) -> Option<(f64, f64)> {
    let rect = compute_display_rect_with_pan(
        canvas.w,
        canvas.h,
        src_size.0,
        src_size.1,
        fit_mode,
        pan_frac.0,
        pan_frac.1,
    );
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return None;
    }
    let local_x = win_pos.0 - canvas.x - rect.x;
    let local_y = win_pos.1 - canvas.y - rect.y;
    if local_x < 0.0 || local_y < 0.0 || local_x > rect.w || local_y > rect.h {
        return None;
    }
    let nx = f64::from(local_x / rect.w).clamp(0.0, 1.0);
    let ny = f64::from(local_y / rect.h).clamp(0.0, 1.0);
    let rx = nx * f64::from(src_size.0.saturating_sub(1));
    let ry = ny * f64::from(src_size.1.saturating_sub(1));
    Some((rx, ry))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModifierState {
    pub control: bool,
    pub shift: bool,
    pub alt: bool,
    pub super_key: bool,
}

pub const KEYSYM_CONTROL_L: i32 = 0xFFE3;
pub const KEYSYM_SHIFT_L: i32 = 0xFFE1;
pub const KEYSYM_ALT_L: i32 = 0xFFE9;
pub const KEYSYM_SUPER_L: i32 = 0xFFEB;
pub const KEYSYM_TAB: i32 = 0xFF09;
pub const KEYSYM_PRINT: i32 = 0xFF61;

/// Computes X11 keysym press/release transitions between two modifier states.
pub fn diff_modifiers(prev: ModifierState, next: ModifierState) -> Vec<(i32, bool)> {
    let mut out = Vec::new();
    if prev.control != next.control {
        out.push((KEYSYM_CONTROL_L, next.control));
    }
    if prev.shift != next.shift {
        out.push((KEYSYM_SHIFT_L, next.shift));
    }
    if prev.alt != next.alt {
        out.push((KEYSYM_ALT_L, next.alt));
    }
    if prev.super_key != next.super_key {
        out.push((KEYSYM_SUPER_L, next.super_key));
    }
    out
}

/// Maps GPUI `Keystroke` (`key` name + optional `key_char`) into an X11 keysym accepted by
/// `org.freedesktop.portal.RemoteDesktop.NotifyKeyboardKeysym`.
pub fn keystroke_to_x11_keysym(key: &str, key_char: Option<&str>) -> Option<i32> {
    let special = match key {
        "enter" => Some(0xFF0D),
        "tab" => Some(KEYSYM_TAB),
        "backspace" => Some(0xFF08),
        "escape" => Some(0xFF1B),
        "delete" => Some(0xFFFF),
        "insert" => Some(0xFF63),
        "home" => Some(0xFF50),
        "end" => Some(0xFF57),
        "pageup" => Some(0xFF55),
        "pagedown" => Some(0xFF56),
        "left" => Some(0xFF51),
        "up" => Some(0xFF52),
        "right" => Some(0xFF53),
        "down" => Some(0xFF54),
        "space" => Some(0x0020),
        "f1" => Some(0xFFBE),
        "f2" => Some(0xFFBF),
        "f3" => Some(0xFFC0),
        "f4" => Some(0xFFC1),
        "f5" => Some(0xFFC2),
        "f6" => Some(0xFFC3),
        "f7" => Some(0xFFC4),
        "f8" => Some(0xFFC5),
        "f9" => Some(0xFFC6),
        "f10" => Some(0xFFC7),
        "f11" => Some(0xFFC8),
        "f12" => Some(0xFFC9),
        "printscreen" => Some(KEYSYM_PRINT),
        "capslock" => Some(0xFFE5),
        _ => None,
    };
    if special.is_some() {
        return special;
    }
    if let Some(ch_str) = key_char {
        let mut chars = ch_str.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            let code = c as u32;
            if (0x20..=0x7E).contains(&code) {
                return Some(code as i32);
            }
            if code >= 0x0100 {
                return Some((0x0100_0000 | code) as i32);
            }
        }
    }
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        let code = c as u32;
        if (0x20..=0x7E).contains(&code) {
            return Some(code as i32);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_landscape_and_portrait_4k_letterbox_accurately() {
        let canvas = RectF {
            x: 0.0,
            y: 48.0,
            w: 1280.0,
            h: 720.0,
        };
        let r = compute_display_rect_with_pan(1280.0, 720.0, 3840, 2160, FitMode::Fit, 0.5, 0.5);
        assert!((r.w - 1280.0).abs() < 0.01);
        assert!((r.h - 720.0).abs() < 0.01);
        let p = map_pointer_in_viewport((640.0, 408.0), canvas, (3840, 2160), FitMode::Fit, (0.5, 0.5))
            .unwrap();
        assert!((p.0 - 1919.5).abs() < 1.0);
        assert!((p.1 - 1079.5).abs() < 1.0);

        let rp = compute_display_rect_with_pan(1280.0, 720.0, 2160, 3840, FitMode::Fit, 0.5, 0.5);
        assert!((rp.w - 405.0).abs() < 0.01);
        assert!((rp.h - 720.0).abs() < 0.01);
        assert!(
            map_pointer_in_viewport((10.0, 400.0), canvas, (2160, 3840), FitMode::Fit, (0.5, 0.5))
                .is_none()
        );
    }

    #[test]
    fn actual_1to1_mode_renders_true_size_and_autopans_across_4k() {
        let r0 = compute_display_rect_with_pan(1280.0, 720.0, 3840, 2160, FitMode::Actual, 0.0, 0.0);
        assert!((r0.w - 3840.0).abs() < 0.01);
        assert!((r0.h - 2160.0).abs() < 0.01);
        assert!((r0.x - 0.0).abs() < 0.01);
        assert!((r0.y - 0.0).abs() < 0.01);

        let canvas = RectF {
            x: 0.0,
            y: 44.0,
            w: 1280.0,
            h: 720.0,
        };
        let p0 = map_pointer_in_viewport((0.0, 44.0), canvas, (3840, 2160), FitMode::Actual, (0.0, 0.0))
            .unwrap();
        assert!(p0.0.abs() < 0.5 && p0.1.abs() < 0.5);

        let p_end = map_pointer_in_viewport(
            (1280.0, 764.0),
            canvas,
            (3840, 2160),
            FitMode::Actual,
            (1.0, 1.0),
        )
        .unwrap();
        assert!((p_end.0 - 3839.0).abs() < 0.5);
        assert!((p_end.1 - 2159.0).abs() < 0.5);
    }

    #[test]
    fn diffs_modifier_transitions_without_stuck_keys() {
        let mut s = ModifierState::default();
        let next = ModifierState {
            control: true,
            shift: false,
            alt: true,
            super_key: false,
        };
        assert_eq!(
            diff_modifiers(s, next),
            vec![(KEYSYM_CONTROL_L, true), (KEYSYM_ALT_L, true)]
        );
        s = next;
        assert_eq!(
            diff_modifiers(s, ModifierState::default()),
            vec![(KEYSYM_CONTROL_L, false), (KEYSYM_ALT_L, false)]
        );
    }

    #[test]
    fn maps_common_keysyms() {
        assert_eq!(keystroke_to_x11_keysym("enter", None), Some(0xFF0D));
        assert_eq!(keystroke_to_x11_keysym("f11", None), Some(0xFFC8));
        assert_eq!(keystroke_to_x11_keysym("a", Some("A")), Some(b'A' as i32));
        assert_eq!(keystroke_to_x11_keysym("printscreen", None), Some(KEYSYM_PRINT));
    }
}
