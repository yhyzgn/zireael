use std::cell::RefCell;
use std::os::fd::OwnedFd;
use std::rc::Rc;
use std::time::{Duration, Instant};

use pipewire as pw;
use pw::spa;
use spa::param::format::{MediaSubtype, MediaType};
use spa::param::format_utils;
use spa::param::video::{VideoFormat, VideoInfoRaw};
use spa::pod::Pod;
use spa::utils::Direction;

use super::frame::{
    normalize_to_rgb24, now_epoch_ms, CaptureError, CapturedFrameReport, LiveFrame, PixelFormat,
};

fn map_video_format(fmt: VideoFormat) -> Option<PixelFormat> {
    match fmt {
        VideoFormat::BGRx => Some(PixelFormat::Bgrx),
        VideoFormat::BGRA => Some(PixelFormat::Bgra),
        VideoFormat::RGBx => Some(PixelFormat::Rgbx),
        VideoFormat::RGBA => Some(PixelFormat::Rgba),
        VideoFormat::RGB => Some(PixelFormat::Rgb24),
        _ => None,
    }
}

struct CaptureState {
    format: Option<VideoInfoRaw>,
    pixel_format: Option<PixelFormat>,
    frames_captured: u32,
    first_frame_bytes: usize,
    first_frame_stride: u32,
    first_frame_rgb24: Option<Vec<u8>>,
    capture_rgb24: bool,
    target_frames: u32,
    started_at: Instant,
    deadline: Instant,
    last_error: Option<String>,
    mainloop: pw::main_loop::MainLoopWeak,
}

fn build_video_format_pod() -> Result<Vec<u8>, CaptureError> {
    let obj = spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamFormat,
        spa::param::ParamType::EnumFormat,
        spa::pod::property!(
            spa::param::format::FormatProperties::MediaType,
            Id,
            MediaType::Video
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::MediaSubtype,
            Id,
            MediaSubtype::Raw
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::BGRA,
            VideoFormat::RGBx,
            VideoFormat::RGBA,
            VideoFormat::RGB
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            spa::utils::Rectangle {
                width: 1920,
                height: 1080,
            },
            spa::utils::Rectangle {
                width: 1,
                height: 1,
            },
            spa::utils::Rectangle {
                width: 8192,
                height: 8192,
            }
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            spa::utils::Fraction { num: 60, denom: 1 },
            spa::utils::Fraction { num: 0, denom: 1 },
            spa::utils::Fraction { num: 120, denom: 1 }
        ),
    );
    let (mut buf, _) = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(obj),
    )
    .map_err(|e| CaptureError::PipeWire(format!("serialize format pod: {e}")))?;
    Ok(std::mem::take(buf.get_mut()))
}

pub struct CaptureOutput {
    pub report: CapturedFrameReport,
    pub first_frame_rgb24: Option<Vec<u8>>,
}

/// Captures `target_frames` raw video frames directly from an XDG Portal PipeWire fd
/// using libpipewire-0.3 (zero GStreamer).
pub fn capture_frames(
    pipewire_fd: OwnedFd,
    node_id: u32,
    target_frames: u32,
    timeout: Duration,
    capture_rgb24: bool,
) -> Result<CaptureOutput, CaptureError> {
    pw::init();

    let mainloop = pw::main_loop::MainLoopRc::new(None)
        .map_err(|e| CaptureError::PipeWire(format!("MainLoopRc::new: {e}")))?;
    let context = pw::context::ContextRc::new(&mainloop, None)
        .map_err(|e| CaptureError::PipeWire(format!("ContextRc::new: {e}")))?;
    let core = context
        .connect_fd_rc(pipewire_fd, None)
        .map_err(|e| CaptureError::PipeWire(format!("connect_fd_rc: {e}")))?;

    let props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Video",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Screen",
    };
    let stream = pw::stream::StreamBox::new(&core, "zireael-capture", props)
        .map_err(|e| CaptureError::PipeWire(format!("StreamBox::new: {e}")))?;

    let started_at = Instant::now();
    let state = Rc::new(RefCell::new(CaptureState {
        format: None,
        pixel_format: None,
        frames_captured: 0,
        first_frame_bytes: 0,
        first_frame_stride: 0,
        first_frame_rgb24: None,
        capture_rgb24,
        target_frames: target_frames.max(1),
        started_at,
        deadline: started_at + timeout,
        last_error: None,
        mainloop: mainloop.downgrade(),
    }));

    let state_param = Rc::clone(&state);
    let state_proc = Rc::clone(&state);
    let state_err = Rc::clone(&state);

    let _listener = stream
        .add_local_listener()
        .state_changed(move |_, _: &mut (), old, new| {
            if let pw::stream::StreamState::Error(msg) = new {
                let mut st = state_err.borrow_mut();
                st.last_error = Some(format!("{old:?} -> Error({msg})"));
                if let Some(ml) = st.mainloop.upgrade() {
                    ml.quit();
                }
            }
        })
        .param_changed(move |_, _, id, param| {
            let Some(param) = param else {
                return;
            };
            if id != spa::param::ParamType::Format.as_raw() {
                return;
            }
            let Ok((media_type, media_subtype)) = format_utils::parse_format(param) else {
                return;
            };
            if media_type != MediaType::Video || media_subtype != MediaSubtype::Raw {
                return;
            }
            let mut info = VideoInfoRaw::new();
            if let Err(err) = info.parse(param) {
                state_param.borrow_mut().last_error = Some(format!("VideoInfoRaw parse: {err}"));
                return;
            }
            let pf = map_video_format(info.format());
            let mut st = state_param.borrow_mut();
            st.pixel_format = pf;
            st.format = Some(info);
        })
        .process(move |stream, _| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let datas = buffer.datas_mut();
            let Some(data) = datas.first_mut() else {
                return;
            };
            let chunk_size = data.chunk().size() as usize;
            let chunk_offset = data.chunk().offset() as usize;
            let chunk_stride = data.chunk().stride();
            let Some(raw) = data.data() else {
                return;
            };

            let mut st = state_proc.borrow_mut();
            if st.frames_captured == 0 {
                st.first_frame_bytes = chunk_size;
                let (Some(info), Some(pf)) = (st.format.as_ref(), st.pixel_format) else {
                    return;
                };
                let size = info.size();
                let bpp: u32 = match pf {
                    PixelFormat::Rgb24 => 3,
                    _ => 4,
                };
                let stride = if chunk_stride > 0 {
                    chunk_stride as u32
                } else {
                    size.width.saturating_mul(bpp)
                };
                st.first_frame_stride = stride;
                if st.capture_rgb24 {
                    let end = chunk_offset.saturating_add(chunk_size).min(raw.len());
                    if chunk_offset < end {
                        let slice = &raw[chunk_offset..end];
                        match normalize_to_rgb24(slice, pf, size.width, size.height, stride) {
                            Ok(rgb) => st.first_frame_rgb24 = Some(rgb),
                            Err(e) => st.last_error = Some(e.to_string()),
                        }
                    }
                }
            }
            st.frames_captured = st.frames_captured.saturating_add(1);
            if st.frames_captured >= st.target_frames || Instant::now() >= st.deadline {
                if let Some(ml) = st.mainloop.upgrade() {
                    ml.quit();
                }
            }
        })
        .register()
        .map_err(|e| CaptureError::PipeWire(format!("stream register: {e}")))?;

    let timer_state = Rc::clone(&state);
    let timer = mainloop.loop_().add_timer(move |_| {
        let st = timer_state.borrow();
        if let Some(ml) = st.mainloop.upgrade() {
            ml.quit();
        }
    });
    timer.update_timer(Some(timeout), None);

    let pod_bytes = build_video_format_pod()?;
    let pod = Pod::from_bytes(&pod_bytes)
        .ok_or_else(|| CaptureError::PipeWire("invalid serialized format pod".into()))?;
    let mut params = [pod];

    stream
        .connect(
            Direction::Input,
            Some(node_id),
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut params,
        )
        .map_err(|e| CaptureError::PipeWire(format!("stream connect: {e}")))?;

    mainloop.run();

    let st = state.borrow();
    if st.frames_captured == 0 {
        if let Some(ref err) = st.last_error {
            return Err(CaptureError::PipeWire(err.clone()));
        }
        return Err(CaptureError::Timeout);
    }
    let Some(info) = st.format.as_ref() else {
        return Err(CaptureError::UnsupportedFormat);
    };
    let Some(format) = st.pixel_format else {
        return Err(CaptureError::UnsupportedFormat);
    };
    let size = info.size();
    let elapsed_ms = st.started_at.elapsed().as_millis();
    let approx_fps = if elapsed_ms > 0 {
        ((st.frames_captured as u128 * 1000) / elapsed_ms) as u32
    } else {
        0
    };
    // Match exact_tiles_v1 v1 limit: longest edge <= 3840 and total pixels <= 3840 * 2160 (landscape OR portrait 4K).
    let exact_rgb24_supported = size.width <= 3840
        && size.height <= 3840
        && (size.width as usize).saturating_mul(size.height as usize) <= 3840 * 2160;

    Ok(CaptureOutput {
        report: CapturedFrameReport {
            node_id,
            format,
            width: size.width,
            height: size.height,
            stride: st.first_frame_stride,
            frames_captured: st.frames_captured,
            elapsed_ms,
            approx_fps,
            first_frame_bytes: st.first_frame_bytes,
            exact_rgb24_supported,
        },
        first_frame_rgb24: st.first_frame_rgb24.clone(),
    })
}

#[derive(Default)]
struct SharedSlot {
    latest: Option<LiveFrame>,
    last_good: Option<LiveFrame>,
    error: Option<String>,
    closed: bool,
}

/// Persistent PipeWire capture stream that keeps one connection open per active monitor
/// and exposes the latest frame without unbounded queuing or per-frame reconnect overhead.
pub struct LivePipeWireStream {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    slot: std::sync::Arc<(std::sync::Mutex<SharedSlot>, std::sync::Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl LivePipeWireStream {
    pub fn start(pipewire_fd: OwnedFd, node_id: u32) -> Result<Self, CaptureError> {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let slot = std::sync::Arc::new((
            std::sync::Mutex::new(SharedSlot {
                latest: None,
                last_good: None,
                error: None,
                closed: false,
            }),
            std::sync::Condvar::new(),
        ));
        let stop_bg = std::sync::Arc::clone(&stop);
        let slot_bg = std::sync::Arc::clone(&slot);

        let thread = std::thread::Builder::new()
            .name(format!("lf-pw-{node_id}"))
            .spawn(move || {
                if let Err(err) = run_live_loop(pipewire_fd, node_id, &stop_bg, &slot_bg) {
                    if let Ok(mut g) = slot_bg.0.lock() {
                        g.error = Some(err.to_string());
                        g.closed = true;
                        slot_bg.1.notify_all();
                    }
                } else if let Ok(mut g) = slot_bg.0.lock() {
                    g.closed = true;
                    slot_bg.1.notify_all();
                }
            })
            .map_err(|e| CaptureError::PipeWire(format!("spawn pipewire thread: {e}")))?;

        Ok(Self {
            stop,
            slot,
            thread: Some(thread),
        })
    }

    /// Non-blocking poll for the newest captured frame (O(1)).
    pub fn try_take_latest(&self) -> Result<Option<LiveFrame>, CaptureError> {
        let mut guard = self
            .slot
            .0
            .lock()
            .map_err(|_| CaptureError::PipeWire("slot mutex poisoned".into()))?;
        if let Some(frame) = guard.latest.take() {
            return Ok(Some(frame));
        }
        if let Some(ref err) = guard.error {
            return Err(CaptureError::PipeWire(err.clone()));
        }
        if guard.closed {
            return Err(CaptureError::Timeout);
        }
        Ok(None)
    }

    /// Returns a clone of the most recent good frame (used for instant monitor switch).
    pub fn last_good(&self) -> Result<Option<LiveFrame>, CaptureError> {
        let guard = self
            .slot
            .0
            .lock()
            .map_err(|_| CaptureError::PipeWire("slot mutex poisoned".into()))?;
        Ok(guard.last_good.clone())
    }

    /// Waits for a fresh frame up to `wait`. On a static screen (damage-driven compositor),
    /// returns a clone of the last captured frame if at least one frame was already received.
    pub fn next_frame(&self, wait: Duration) -> Result<LiveFrame, CaptureError> {
        let deadline = Instant::now() + wait;
        let mut guard = self
            .slot
            .0
            .lock()
            .map_err(|_| CaptureError::PipeWire("slot mutex poisoned".into()))?;
        loop {
            if let Some(frame) = guard.latest.take() {
                return Ok(frame);
            }
            if let Some(ref err) = guard.error {
                return Err(CaptureError::PipeWire(err.clone()));
            }
            if guard.closed {
                if let Some(ref last) = guard.last_good {
                    return Ok(last.clone());
                }
                return Err(CaptureError::Timeout);
            }
            let now = Instant::now();
            if now >= deadline {
                if let Some(ref last) = guard.last_good {
                    return Ok(last.clone());
                }
                return Err(CaptureError::Timeout);
            }
            let (next_guard, _) = self
                .slot
                .1
                .wait_timeout(guard, deadline - now)
                .map_err(|_| CaptureError::PipeWire("slot condvar poisoned".into()))?;
            guard = next_guard;
        }
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for LivePipeWireStream {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn run_live_loop(
    pipewire_fd: OwnedFd,
    node_id: u32,
    stop: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    slot: &std::sync::Arc<(std::sync::Mutex<SharedSlot>, std::sync::Condvar)>,
) -> Result<(), CaptureError> {
    use std::sync::atomic::Ordering;

    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)
        .map_err(|e| CaptureError::PipeWire(format!("MainLoopRc::new: {e}")))?;
    let context = pw::context::ContextRc::new(&mainloop, None)
        .map_err(|e| CaptureError::PipeWire(format!("ContextRc::new: {e}")))?;
    let core = context
        .connect_fd_rc(pipewire_fd, None)
        .map_err(|e| CaptureError::PipeWire(format!("connect_fd_rc: {e}")))?;

    let props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Video",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Screen",
    };
    let stream = pw::stream::StreamBox::new(&core, "zireael-live", props)
        .map_err(|e| CaptureError::PipeWire(format!("StreamBox::new: {e}")))?;

    struct LiveState {
        format: Option<VideoInfoRaw>,
        pixel_format: Option<PixelFormat>,
        seq: u64,
    }
    let state = Rc::new(RefCell::new(LiveState {
        format: None,
        pixel_format: None,
        seq: 0,
    }));
    let state_param = Rc::clone(&state);
    let state_proc = Rc::clone(&state);
    let slot_err = std::sync::Arc::clone(slot);
    let ml_err = mainloop.downgrade();
    let slot_proc = std::sync::Arc::clone(slot);

    let _listener = stream
        .add_local_listener()
        .state_changed(move |_, _: &mut (), old, new| {
            if let pw::stream::StreamState::Error(msg) = new {
                if let Ok(mut g) = slot_err.0.lock() {
                    g.error = Some(format!("{old:?} -> Error({msg})"));
                    slot_err.1.notify_all();
                }
                if let Some(ml) = ml_err.upgrade() {
                    ml.quit();
                }
            }
        })
        .param_changed(move |_, _, id, param| {
            let Some(param) = param else {
                return;
            };
            if id != spa::param::ParamType::Format.as_raw() {
                return;
            }
            let Ok((media_type, media_subtype)) = format_utils::parse_format(param) else {
                return;
            };
            if media_type != MediaType::Video || media_subtype != MediaSubtype::Raw {
                return;
            }
            let mut info = VideoInfoRaw::new();
            if info.parse(param).is_ok() {
                let pf = map_video_format(info.format());
                let mut st = state_param.borrow_mut();
                st.pixel_format = pf;
                st.format = Some(info);
            }
        })
        .process(move |stream, _| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let datas = buffer.datas_mut();
            let Some(data) = datas.first_mut() else {
                return;
            };
            let chunk_size = data.chunk().size() as usize;
            let chunk_offset = data.chunk().offset() as usize;
            let chunk_stride = data.chunk().stride();
            let Some(raw) = data.data() else {
                return;
            };
            let mut st = state_proc.borrow_mut();
            let (Some(info), Some(pf)) = (st.format.as_ref(), st.pixel_format) else {
                return;
            };
            let size = info.size();
            let bpp: u32 = match pf {
                PixelFormat::Rgb24 => 3,
                _ => 4,
            };
            let stride = if chunk_stride > 0 {
                chunk_stride as u32
            } else {
                size.width.saturating_mul(bpp)
            };
            let end = chunk_offset.saturating_add(chunk_size).min(raw.len());
            if chunk_offset >= end {
                return;
            }
            let slice = &raw[chunk_offset..end];
            let mut rgb_vec = Vec::new();
            if super::frame::normalize_to_rgb24_into(
                slice,
                pf,
                size.width,
                size.height,
                stride,
                &mut rgb_vec,
            )
            .is_ok()
            {
                st.seq = st.seq.saturating_add(1);
                let frame = LiveFrame {
                    seq: st.seq,
                    captured_at_ms: now_epoch_ms(),
                    format: pf,
                    width: size.width,
                    height: size.height,
                    rgb24: std::sync::Arc::new(rgb_vec),
                };
                if let Ok(mut g) = slot_proc.0.lock() {
                    g.last_good = Some(frame.clone());
                    g.latest = Some(frame);
                    slot_proc.1.notify_all();
                }
            }
        })
        .register()
        .map_err(|e| CaptureError::PipeWire(format!("stream register: {e}")))?;

    let stop_check = std::sync::Arc::clone(stop);
    let ml_stop = mainloop.downgrade();
    let timer = mainloop.loop_().add_timer(move |_| {
        if stop_check.load(Ordering::SeqCst) {
            if let Some(ml) = ml_stop.upgrade() {
                ml.quit();
            }
        }
    });
    timer.update_timer(
        Some(Duration::from_millis(5)),
        Some(Duration::from_millis(5)),
    );

    let pod_bytes = build_video_format_pod()?;
    let pod = Pod::from_bytes(&pod_bytes)
        .ok_or_else(|| CaptureError::PipeWire("invalid serialized format pod".into()))?;
    let mut params = [pod];
    stream
        .connect(
            Direction::Input,
            Some(node_id),
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut params,
        )
        .map_err(|e| CaptureError::PipeWire(format!("stream connect: {e}")))?;

    mainloop.run();
    Ok(())
}

/// Captures multiple PipeWire monitor nodes over a **single** PipeWire connection (`CoreRc`)
/// and single `MainLoopRc` thread. Never `dup()` a `pipewire_fd` across threads: two threads
/// reading/writing the same Unix socket corrupts PipeWire framing and stalls both streams.
pub struct MultiPipeWireCapture {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    active_index: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    slots: Vec<std::sync::Arc<(std::sync::Mutex<SharedSlot>, std::sync::Condvar)>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl MultiPipeWireCapture {
    pub fn start(
        pipewire_fd: OwnedFd,
        node_ids: Vec<u32>,
        initial_active: usize,
    ) -> Result<Self, CaptureError> {
        Self::start_with_wake(pipewire_fd, node_ids, initial_active, None)
    }

    pub fn start_with_wake(
        pipewire_fd: OwnedFd,
        node_ids: Vec<u32>,
        initial_active: usize,
        on_frame: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Self, CaptureError> {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let active_index = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(
            initial_active.min(node_ids.len().saturating_sub(1)),
        ));
        let slots: Vec<_> = (0..node_ids.len())
            .map(|_| {
                std::sync::Arc::new((
                    std::sync::Mutex::new(SharedSlot::default()),
                    std::sync::Condvar::new(),
                ))
            })
            .collect();

        let stop_bg = std::sync::Arc::clone(&stop);
        let active_bg = std::sync::Arc::clone(&active_index);
        let slots_bg: Vec<_> = slots.iter().map(std::sync::Arc::clone).collect();

        let thread = std::thread::Builder::new()
            .name("lf-pw-multi".into())
            .spawn(move || {
                if let Err(err) =
                    run_multi_loop(pipewire_fd, &node_ids, &stop_bg, &active_bg, &slots_bg, on_frame)
                {
                    for s in &slots_bg {
                        if let Ok(mut g) = s.0.lock() {
                            g.error = Some(err.to_string());
                            g.closed = true;
                            s.1.notify_all();
                        }
                    }
                } else {
                    for s in &slots_bg {
                        if let Ok(mut g) = s.0.lock() {
                            g.closed = true;
                            s.1.notify_all();
                        }
                    }
                }
            })
            .map_err(|e| CaptureError::PipeWire(format!("spawn multi pipewire thread: {e}")))?;

        Ok(Self {
            stop,
            active_index,
            slots,
            thread: Some(thread),
        })
    }

    pub fn set_active(&self, index: usize) {
        if index < self.slots.len() {
            self.active_index
                .store(index, std::sync::atomic::Ordering::Release);
        }
    }

    pub fn try_take_latest(&self, index: usize) -> Result<Option<LiveFrame>, CaptureError> {
        let Some(slot) = self.slots.get(index) else {
            return Err(CaptureError::PipeWire(format!("invalid stream index {index}")));
        };
        let mut guard = slot
            .0
            .lock()
            .map_err(|_| CaptureError::PipeWire("slot mutex poisoned".into()))?;
        if let Some(frame) = guard.latest.take() {
            return Ok(Some(frame));
        }
        if let Some(ref err) = guard.error {
            return Err(CaptureError::PipeWire(err.clone()));
        }
        if guard.closed {
            return Err(CaptureError::Timeout);
        }
        Ok(None)
    }

    pub fn last_good(&self, index: usize) -> Result<Option<LiveFrame>, CaptureError> {
        let Some(slot) = self.slots.get(index) else {
            return Err(CaptureError::PipeWire(format!("invalid stream index {index}")));
        };
        let guard = slot
            .0
            .lock()
            .map_err(|_| CaptureError::PipeWire("slot mutex poisoned".into()))?;
        Ok(guard.last_good.clone())
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MultiPipeWireCapture {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn run_multi_loop(
    pipewire_fd: OwnedFd,
    node_ids: &[u32],
    stop: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    active_index: &std::sync::Arc<std::sync::atomic::AtomicUsize>,
    slots: &[std::sync::Arc<(std::sync::Mutex<SharedSlot>, std::sync::Condvar)>],
    on_frame: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
) -> Result<(), CaptureError> {
    use std::sync::atomic::Ordering;

    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)
        .map_err(|e| CaptureError::PipeWire(format!("MainLoopRc::new: {e}")))?;
    let context = pw::context::ContextRc::new(&mainloop, None)
        .map_err(|e| CaptureError::PipeWire(format!("ContextRc::new: {e}")))?;
    let core = context
        .connect_fd_rc(pipewire_fd, None)
        .map_err(|e| CaptureError::PipeWire(format!("connect_fd_rc: {e}")))?;

    let pod_bytes = build_video_format_pod()?;
    let pod = Pod::from_bytes(&pod_bytes)
        .ok_or_else(|| CaptureError::PipeWire("invalid serialized format pod".into()))?;

    struct LiveState {
        format: Option<VideoInfoRaw>,
        pixel_format: Option<PixelFormat>,
        seq: u64,
        has_first: bool,
        buf_pool: Vec<std::sync::Arc<Vec<u8>>>,
    }

    let mut _streams = Vec::with_capacity(node_ids.len());
    let mut _listeners = Vec::with_capacity(node_ids.len());

    for (idx, &node_id) in node_ids.iter().enumerate() {
        let props = pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
        };
        let stream = pw::stream::StreamBox::new(&core, &format!("zireael-s{idx}"), props)
            .map_err(|e| CaptureError::PipeWire(format!("StreamBox::new({idx}): {e}")))?;

        let state = Rc::new(RefCell::new(LiveState {
            format: None,
            pixel_format: None,
            seq: 0,
            has_first: false,
            buf_pool: Vec::with_capacity(4),
        }));
        let state_param = Rc::clone(&state);
        let state_proc = Rc::clone(&state);
        let slot_err = std::sync::Arc::clone(&slots[idx]);
        let slot_proc = std::sync::Arc::clone(&slots[idx]);
        let active_proc = std::sync::Arc::clone(active_index);
        let wake_proc = on_frame.clone();

        let listener = stream
            .add_local_listener()
            .state_changed(move |_, _: &mut (), old, new| {
                if let pw::stream::StreamState::Error(msg) = new {
                    if let Ok(mut g) = slot_err.0.lock() {
                        g.error = Some(format!("stream {idx}: {old:?} -> Error({msg})"));
                        slot_err.1.notify_all();
                    }
                }
            })
            .param_changed(move |_, _, id, param| {
                let Some(param) = param else {
                    return;
                };
                if id != spa::param::ParamType::Format.as_raw() {
                    return;
                }
                let Ok((media_type, media_subtype)) = format_utils::parse_format(param) else {
                    return;
                };
                if media_type != MediaType::Video || media_subtype != MediaSubtype::Raw {
                    return;
                }
                let mut info = VideoInfoRaw::new();
                if info.parse(param).is_ok() {
                    let pf = map_video_format(info.format());
                    let mut st = state_param.borrow_mut();
                    st.pixel_format = pf;
                    st.format = Some(info);
                }
            })
            .process(move |stream, _| {
                // Drain all queued buffers and keep only the newest one (strict drop-stale).
                let mut latest_buf = None;
                while let Some(buf) = stream.dequeue_buffer() {
                    latest_buf = Some(buf);
                }
                let Some(mut buffer) = latest_buf else {
                    return;
                };
                let is_active = active_proc.load(Ordering::Acquire) == idx;
                let mut st = state_proc.borrow_mut();
                // Always capture the first frame so switching is instant; skip inactive CPU normalize thereafter.
                if !is_active && st.has_first {
                    return;
                }
                let captured_at_ms = now_epoch_ms();
                let datas = buffer.datas_mut();
                let Some(data) = datas.first_mut() else {
                    return;
                };
                let chunk_size = data.chunk().size() as usize;
                let chunk_offset = data.chunk().offset() as usize;
                let chunk_stride = data.chunk().stride();
                let Some(raw) = data.data() else {
                    return;
                };
                let (Some(info), Some(pf)) = (st.format.as_ref(), st.pixel_format) else {
                    return;
                };
                let size = info.size();
                let bpp: u32 = match pf {
                    PixelFormat::Rgb24 => 3,
                    _ => 4,
                };
                let stride = if chunk_stride > 0 {
                    chunk_stride as u32
                } else {
                    size.width.saturating_mul(bpp)
                };
                let end = chunk_offset.saturating_add(chunk_size).min(raw.len());
                if chunk_offset >= end {
                    return;
                }
                let slice = &raw[chunk_offset..end];
                // Reuse a pre-faulted 25MB+ RGB24 buffer from the pool when available
                // to avoid per-frame mmap() + kernel zero-page faults on 4K60 streams.
                let mut recycled = st
                    .buf_pool
                    .iter()
                    .position(|b| std::sync::Arc::strong_count(b) == 1)
                    .map(|pos| st.buf_pool.swap_remove(pos))
                    .unwrap_or_else(|| std::sync::Arc::new(Vec::new()));
                let convert_ok = if let Some(rgb_vec) = std::sync::Arc::get_mut(&mut recycled) {
                    super::frame::normalize_to_rgb24_into(
                        slice,
                        pf,
                        size.width,
                        size.height,
                        stride,
                        rgb_vec,
                    )
                    .is_ok()
                } else {
                    false
                };
                if convert_ok {
                    let frame_arc = std::sync::Arc::clone(&recycled);
                    if st.buf_pool.len() < 4 {
                        st.buf_pool.push(recycled);
                    }
                    st.seq = st.seq.saturating_add(1);
                    st.has_first = true;
                    let frame = LiveFrame {
                        seq: st.seq,
                        captured_at_ms,
                        format: pf,
                        width: size.width,
                        height: size.height,
                        rgb24: frame_arc,
                    };
                    if let Ok(mut g) = slot_proc.0.lock() {
                        g.last_good = Some(frame.clone());
                        g.latest = Some(frame);
                        slot_proc.1.notify_all();
                    }
                    if let Some(ref wake) = wake_proc {
                        wake();
                    }
                } else if st.buf_pool.len() < 4 {
                    st.buf_pool.push(recycled);
                }
            })
            .register()
            .map_err(|e| CaptureError::PipeWire(format!("stream register({idx}): {e}")))?;

        let mut params = [pod];
        stream
            .connect(
                Direction::Input,
                Some(node_id),
                pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
                &mut params,
            )
            .map_err(|e| CaptureError::PipeWire(format!("stream connect({idx}): {e}")))?;

        _listeners.push(listener);
        _streams.push(stream);
    }

    let stop_check = std::sync::Arc::clone(stop);
    let ml_stop = mainloop.downgrade();
    let timer = mainloop.loop_().add_timer(move |_| {
        if stop_check.load(Ordering::SeqCst) {
            if let Some(ml) = ml_stop.upgrade() {
                ml.quit();
            }
        }
    });
    timer.update_timer(
        Some(Duration::from_millis(5)),
        Some(Duration::from_millis(5)),
    );

    mainloop.run();
    Ok(())
}
