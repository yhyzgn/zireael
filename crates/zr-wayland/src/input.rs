use std::collections::{BTreeSet, HashMap};

use thiserror::Error;
use zbus::zvariant::{OwnedObjectPath, Value};
use zbus::Connection;

const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const REMOTE_DESKTOP_IFACE: &str = "org.freedesktop.portal.RemoteDesktop";

const KEY_STATE_RELEASED: u32 = 0;
const KEY_STATE_PRESSED: u32 = 1;

#[derive(Debug, Error)]
pub enum PortalInputError {
    #[error("dbus error: {0}")]
    Dbus(#[from] zbus::Error),
    #[error("invalid coordinate {x},{y} for stream size {width}x{height}")]
    OutOfBounds {
        x: f64,
        y: f64,
        width: i32,
        height: i32,
    },
}

/// Safe wrapper over `org.freedesktop.portal.RemoteDesktop` input calls, tracking pressed
/// keys and buttons so disconnect/revocation can always release them (no stuck keys).
pub struct PortalInputController {
    conn: Connection,
    session_handle: OwnedObjectPath,
    pressed_keysyms: BTreeSet<i32>,
    pressed_buttons: BTreeSet<i32>,
}

impl PortalInputController {
    pub(crate) fn new(conn: Connection, session_handle: OwnedObjectPath) -> Self {
        Self {
            conn,
            session_handle,
            pressed_keysyms: BTreeSet::new(),
            pressed_buttons: BTreeSet::new(),
        }
    }

    pub async fn move_pointer_absolute(
        &self,
        stream_node_id: u32,
        x: f64,
        y: f64,
        stream_size: Option<(i32, i32)>,
    ) -> Result<(), PortalInputError> {
        if !x.is_finite() || !y.is_finite() || x < 0.0 || y < 0.0 {
            return Err(PortalInputError::OutOfBounds {
                x,
                y,
                width: stream_size.map_or(0, |s| s.0),
                height: stream_size.map_or(0, |s| s.1),
            });
        }
        let (cx, cy) = match stream_size {
            Some((w, h)) if w > 0 && h > 0 => (x.clamp(0.0, w as f64), y.clamp(0.0, h as f64)),
            _ => (x, y),
        };
        let opts: HashMap<&str, Value<'_>> = HashMap::new();
        self.conn
            .call_method(
                Some(PORTAL_DEST),
                PORTAL_PATH,
                Some(REMOTE_DESKTOP_IFACE),
                "NotifyPointerMotionAbsolute",
                &(&self.session_handle, opts, stream_node_id, cx, cy),
            )
            .await?;
        Ok(())
    }

    pub async fn pointer_button(&mut self, button: i32, down: bool) -> Result<(), PortalInputError> {
        let state = if down {
            KEY_STATE_PRESSED
        } else {
            KEY_STATE_RELEASED
        };
        let opts: HashMap<&str, Value<'_>> = HashMap::new();
        self.conn
            .call_method(
                Some(PORTAL_DEST),
                PORTAL_PATH,
                Some(REMOTE_DESKTOP_IFACE),
                "NotifyPointerButton",
                &(&self.session_handle, opts, button, state),
            )
            .await?;
        if down {
            self.pressed_buttons.insert(button);
        } else {
            self.pressed_buttons.remove(&button);
        }
        Ok(())
    }

    pub async fn pointer_axis(&self, dx: f64, dy: f64) -> Result<(), PortalInputError> {
        if !dx.is_finite() || !dy.is_finite() {
            return Ok(());
        }
        let opts: HashMap<&str, Value<'_>> = HashMap::new();
        self.conn
            .call_method(
                Some(PORTAL_DEST),
                PORTAL_PATH,
                Some(REMOTE_DESKTOP_IFACE),
                "NotifyPointerAxis",
                &(&self.session_handle, opts, dx, dy),
            )
            .await?;
        Ok(())
    }

    pub async fn keyboard_keysym(&mut self, keysym: i32, down: bool) -> Result<(), PortalInputError> {
        let state = if down {
            KEY_STATE_PRESSED
        } else {
            KEY_STATE_RELEASED
        };
        let opts: HashMap<&str, Value<'_>> = HashMap::new();
        self.conn
            .call_method(
                Some(PORTAL_DEST),
                PORTAL_PATH,
                Some(REMOTE_DESKTOP_IFACE),
                "NotifyKeyboardKeysym",
                &(&self.session_handle, opts, keysym, state),
            )
            .await?;
        if down {
            self.pressed_keysyms.insert(keysym);
        } else {
            self.pressed_keysyms.remove(&keysym);
        }
        Ok(())
    }

    pub async fn release_all(&mut self) {
        let keys: Vec<i32> = self.pressed_keysyms.iter().copied().collect();
        for ks in keys {
            let _ = self.keyboard_keysym(ks, false).await;
        }
        let buttons: Vec<i32> = self.pressed_buttons.iter().copied().collect();
        for btn in buttons {
            let _ = self.pointer_button(btn, false).await;
        }
    }

    pub fn pressed_count(&self) -> usize {
        self.pressed_keysyms.len() + self.pressed_buttons.len()
    }
}
