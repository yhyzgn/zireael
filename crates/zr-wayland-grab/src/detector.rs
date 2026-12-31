/// Linux evdev keycode for Right Control (`KEY_RIGHTCTRL`).
/// Wayland `wl_keyboard::Event::Key` delivers raw Linux evdev keycodes directly.
pub const EVDEV_KEY_RIGHTCTRL: u32 = 97;

/// Tracks physical press edges of Right Control (`KEY_RIGHTCTRL = 97`) to trigger instant
/// grab-release / grab-toggle with zero delay and full immunity to echoed `Left Ctrl` keys.
#[derive(Clone, Copy, Debug, Default)]
pub struct RightCtrlTrigger {
    right_ctrl_down: bool,
}

impl RightCtrlTrigger {
    /// Returns `true` once on each fresh physical press of Right Ctrl.
    pub fn on_key(&mut self, evdev_key: u32, pressed: bool) -> bool {
        if evdev_key != EVDEV_KEY_RIGHTCTRL {
            return false;
        }
        if pressed {
            if !self.right_ctrl_down {
                self.right_ctrl_down = true;
                return true;
            }
            return false;
        }
        self.right_ctrl_down = false;
        false
    }

    pub fn reset(&mut self) {
        self.right_ctrl_down = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fires_immediately_on_right_ctrl_press_and_ignores_repeats() {
        let mut t = RightCtrlTrigger::default();
        assert!(t.on_key(EVDEV_KEY_RIGHTCTRL, true));
        assert!(!t.on_key(EVDEV_KEY_RIGHTCTRL, true));
        assert!(!t.on_key(EVDEV_KEY_RIGHTCTRL, false));
        assert!(t.on_key(EVDEV_KEY_RIGHTCTRL, true));
    }

    #[test]
    fn ignores_left_ctrl_and_other_keys() {
        let mut t = RightCtrlTrigger::default();
        assert!(!t.on_key(29, true));
        assert!(!t.on_key(29, false));
        assert!(!t.on_key(46, true));
    }

    #[test]
    fn focus_leave_resets_pressed_state() {
        let mut t = RightCtrlTrigger::default();
        assert!(t.on_key(EVDEV_KEY_RIGHTCTRL, true));
        t.reset();
        assert!(t.on_key(EVDEV_KEY_RIGHTCTRL, true));
    }
}
