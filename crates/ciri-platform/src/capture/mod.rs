#[cfg(any(target_os = "windows", target_os = "macos"))]
pub mod desktop_capture;
pub mod frame;
#[cfg(target_os = "linux")]
pub mod pipewire_stream;

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub use desktop_capture::{enumerate_monitors, DesktopMonitorInfo, MultiDesktopCapture};
pub use frame::{
    normalize_to_rgb24, normalize_to_rgb24_into, now_epoch_ms, CaptureError, CapturedFrameReport,
    LiveFrame, PixelFormat,
};
#[cfg(target_os = "linux")]
pub use pipewire_stream::{
    capture_frames, CaptureOutput, LivePipeWireStream, MultiPipeWireCapture,
};
