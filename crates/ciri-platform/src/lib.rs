pub mod capture;
#[cfg(target_os = "linux")]
pub mod wayland;

pub use capture::{
    normalize_to_rgb24, normalize_to_rgb24_into, now_epoch_ms, CaptureError, CapturedFrameReport,
    LiveFrame, PixelFormat,
};
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub use capture::{enumerate_monitors, DesktopMonitorInfo, MultiDesktopCapture};
#[cfg(target_os = "linux")]
pub use capture::{capture_frames, CaptureOutput, LivePipeWireStream, MultiPipeWireCapture};
