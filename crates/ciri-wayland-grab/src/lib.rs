//! Isolated cross-platform native input-grab FFI bridge:
//! - Linux Wayland: `zwp_keyboard_shortcuts_inhibit_manager_v1` + `zwp_pointer_constraints_v1`
//! - Windows Win32: `WH_KEYBOARD_LL` low-level keyboard hook + `ClipCursor` confinement
//! - macOS AppKit: CoreGraphics `CGEventTap` + `AXIsProcessTrusted` capability detection
//!
//! All platforms support standalone Right-Ctrl instant release/toggle, keeping `unsafe_code = "forbid"`
//! across the rest of the workspace.

pub mod detector;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum GrabError {
    #[error("window does not expose a Wayland display/surface handle")]
    NotWayland,
    #[error("input grab is not supported for this window handle")]
    NotSupported,
    #[error("failed to extract raw window handle: {0}")]
    Handle(String),
    #[error("failed to spawn input grab worker thread: {0}")]
    Spawn(#[from] std::io::Error),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GrabCapabilities {
    pub shortcuts_inhibit_supported: bool,
    pub pointer_constraints_supported: bool,
    pub keyboard_bound: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrabEvent {
    Ready(GrabCapabilities),
    ShortcutsInhibitChanged(bool),
    PointerConfineChanged(bool),
    RightCtrlPressed { released_active_grab: bool },
    /// System shortcut key intercepted at OS hook level (e.g., Win, Alt+Tab) to be forwarded
    /// directly to the remote host instead of triggering locally.
    ForwardedKey { keysym: i32, down: bool },
}

#[cfg(target_os = "linux")]
pub use linux::WaylandInputGrabber;
#[cfg(target_os = "macos")]
pub use macos::WaylandInputGrabber;
#[cfg(target_os = "windows")]
pub use windows::WaylandInputGrabber;

/// Returns a monotonic OS clipboard sequence number when supported
/// (Windows `GetClipboardSequenceNumber`, macOS `NSPasteboard.changeCount`),
/// allowing zero-CPU change detection without spawning subprocesses on every poll tick.
pub fn clipboard_sequence_number() -> Option<u32> {
    #[cfg(target_os = "windows")]
    {
        Some(windows::clipboard_sequence_number())
    }
    #[cfg(target_os = "macos")]
    {
        Some(macos::clipboard_sequence_number())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        None
    }
}

/// Excludes a privacy curtain window from OS screen capture (`WDA_EXCLUDEFROMCAPTURE` on Windows,
/// `NSWindowSharingNone` on macOS) and optionally makes it click-through & non-activating so the
/// remote controller sees and controls the real desktop underneath.
pub fn configure_privacy_curtain_window<W: raw_window_handle::HasWindowHandle>(
    window: &W,
    click_through: bool,
) -> bool {
    #[cfg(target_os = "windows")]
    {
        windows::configure_privacy_curtain_window(window, click_through)
    }
    #[cfg(target_os = "macos")]
    {
        macos::configure_privacy_curtain_window(window, click_through)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (window, click_through);
        false
    }
}
