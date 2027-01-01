use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use xcap::{FrameBufferPool, FrameReceiver, Monitor, VideoRecorder, VideoRecorderOptions};

use super::frame::{normalize_to_rgb24_into, now_epoch_ms, CaptureError, LiveFrame, PixelFormat};

#[derive(Clone, Debug)]
pub struct DesktopMonitorInfo {
    pub index: u32,
    pub node_id: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub pos_x: i32,
    pub pos_y: i32,
}

pub fn enumerate_monitors() -> Result<Vec<DesktopMonitorInfo>, CaptureError> {
    let monitors = Monitor::all()
        .map_err(|e| CaptureError::Desktop(format!("enumerate monitors: {e}")))?;
    let mut out = Vec::with_capacity(monitors.len());
    for (idx, m) in monitors.into_iter().enumerate() {
        let id = m.id().unwrap_or((idx + 1) as u32);
        let name = m
            .name()
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("display-{}", idx + 1));
        let width = m.width().unwrap_or(0);
        let height = m.height().unwrap_or(0);
        let pos_x = m.x().unwrap_or(0);
        let pos_y = m.y().unwrap_or(0);
        if width == 0 || height == 0 {
            continue;
        }
        out.push(DesktopMonitorInfo {
            index: out.len() as u32,
            node_id: id,
            name,
            width,
            height,
            pos_x,
            pos_y,
        });
    }
    if out.is_empty() {
        return Err(CaptureError::Desktop(
            "no active monitors detected (check OS screen recording permission)".into(),
        ));
    }
    Ok(out)
}

#[derive(Default)]
struct StreamSlot {
    latest: Option<LiveFrame>,
    last_good: Option<LiveFrame>,
    error: Option<String>,
    closed: bool,
}

/// Cross-platform (Windows & macOS) multi-monitor desktop capturer with drop-stale
/// latest-frame semantics and event-driven wake callback matching `MultiPipeWireCapture`.
pub struct MultiDesktopCapture {
    stop: Arc<AtomicBool>,
    active_idx: Arc<AtomicUsize>,
    cursor_pos: Arc<Mutex<Option<(usize, i32, i32)>>>,
    slots: Vec<Arc<Mutex<StreamSlot>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl MultiDesktopCapture {
    pub fn start_with_wake(
        monitor_count: usize,
        initial_active: usize,
        on_frame: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Self, CaptureError> {
        if monitor_count == 0 {
            return Err(CaptureError::Desktop("monitor_count must be > 0".into()));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let active_idx = Arc::new(AtomicUsize::new(initial_active.min(monitor_count - 1)));
        let cursor_pos = Arc::new(Mutex::new(None));
        let slots: Vec<Arc<Mutex<StreamSlot>>> = (0..monitor_count)
            .map(|_| Arc::new(Mutex::new(StreamSlot::default())))
            .collect();

        let stop_bg = Arc::clone(&stop);
        let active_bg = Arc::clone(&active_idx);
        let cursor_bg = Arc::clone(&cursor_pos);
        let slots_bg: Vec<Arc<Mutex<StreamSlot>>> = slots.iter().map(Arc::clone).collect();

        let thread = std::thread::Builder::new()
            .name("zr-desktop-cap".into())
            .spawn(move || {
                if let Err(err) =
                    run_capture_loop(&stop_bg, &active_bg, &cursor_bg, &slots_bg, on_frame)
                {
                    let msg = err.to_string();
                    for s in &slots_bg {
                        if let Ok(mut g) = s.lock() {
                            g.error = Some(msg.clone());
                            g.closed = true;
                        }
                    }
                } else {
                    for s in &slots_bg {
                        if let Ok(mut g) = s.lock() {
                            g.closed = true;
                        }
                    }
                }
            })
            .map_err(|e| CaptureError::Desktop(format!("spawn desktop capture thread: {e}")))?;

        Ok(Self {
            stop,
            active_idx,
            cursor_pos,
            slots,
            thread: Some(thread),
        })
    }

    pub fn set_active(&self, index: usize) {
        if index < self.slots.len() {
            self.active_idx.store(index, Ordering::Relaxed);
        }
    }

    pub fn set_cursor_pos(&self, monitor_idx: usize, x: i32, y: i32) {
        if let Ok(mut g) = self.cursor_pos.lock() {
            *g = Some((monitor_idx, x, y));
        }
    }

    pub fn try_take_latest(&self, index: usize) -> Result<Option<LiveFrame>, CaptureError> {
        let Some(slot) = self.slots.get(index) else {
            return Err(CaptureError::Desktop(format!(
                "invalid monitor index {index}"
            )));
        };
        let mut guard = slot
            .lock()
            .map_err(|_| CaptureError::Desktop("capture slot mutex poisoned".into()))?;
        if let Some(frame) = guard.latest.take() {
            return Ok(Some(frame));
        }
        if let Some(ref err) = guard.error {
            return Err(CaptureError::Desktop(err.clone()));
        }
        if guard.closed {
            return Err(CaptureError::Timeout);
        }
        Ok(None)
    }

    pub fn last_good(&self, index: usize) -> Result<Option<LiveFrame>, CaptureError> {
        let Some(slot) = self.slots.get(index) else {
            return Ok(None);
        };
        let guard = slot
            .lock()
            .map_err(|_| CaptureError::Desktop("capture slot mutex poisoned".into()))?;
        Ok(guard.last_good.clone())
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MultiDesktopCapture {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn run_capture_loop(
    stop: &Arc<AtomicBool>,
    active_idx: &Arc<AtomicUsize>,
    cursor_pos: &Arc<Mutex<Option<(usize, i32, i32)>>>,
    slots: &[Arc<Mutex<StreamSlot>>],
    on_frame: Option<Arc<dyn Fn() + Send + Sync>>,
) -> Result<(), CaptureError> {
    let mut monitors: Vec<Monitor> = Monitor::all()
        .map_err(|e| CaptureError::Desktop(format!("enumerate monitors: {e}")))?
        .into_iter()
        .filter(|m| m.width().unwrap_or(0) > 0 && m.height().unwrap_or(0) > 0)
        .collect();
    if monitors.is_empty() {
        return Err(CaptureError::Desktop("no active monitors available".into()));
    }

    let mut seq: u64 = 0;
    let mut last_idx: usize = usize::MAX;
    let mut prev_cursor: Option<(usize, i32, i32)> = None;
    let mut last_raw_rgba: Vec<u8> = Vec::new();
    let mut last_dims: (u32, u32) = (0, 0);
    let mut buf_pool: Vec<Arc<Vec<u8>>> = Vec::with_capacity(4);
    let frame_pool = FrameBufferPool::new(4);

    // Persistent DXGI Desktop Duplication (Windows) / ScreenCaptureKit (macOS) recorder for
    // 60+ FPS, ~1-2ms capture latency (vs ~65ms GDI BitBlt in `capture_image()`).
    let mut active_recorder: Option<(VideoRecorder, FrameReceiver)> = None;

    let publish_rgba = |raw: &[u8],
                        width: u32,
                        height: u32,
                        idx: usize,
                        cur_cursor: Option<(usize, i32, i32)>,
                        seq: &mut u64,
                        buf_pool: &mut Vec<Arc<Vec<u8>>>| {
        let stride = width.saturating_mul(4);
        let mut recycled = buf_pool
            .iter()
            .position(|b| Arc::strong_count(b) == 1)
            .map(|pos| buf_pool.swap_remove(pos))
            .unwrap_or_else(|| Arc::new(Vec::new()));
        let convert_ok = if let Some(rgb_vec) = Arc::get_mut(&mut recycled) {
            let ok = normalize_to_rgb24_into(
                raw,
                PixelFormat::Rgba,
                width,
                height,
                stride,
                rgb_vec,
            )
            .is_ok();
            if ok {
                if let Some((c_idx, cx, cy)) = cur_cursor {
                    if c_idx == idx {
                        draw_arrow_cursor_rgb24(rgb_vec, width, height, cx, cy);
                    }
                }
            }
            ok
        } else {
            false
        };
        if convert_ok {
            *seq = seq.saturating_add(1);
            let rgb_arc = Arc::clone(&recycled);
            let frame = LiveFrame {
                seq: *seq,
                captured_at_ms: now_epoch_ms(),
                format: PixelFormat::Rgba,
                width,
                height,
                rgb24: rgb_arc,
            };
            if let Some(slot) = slots.get(idx) {
                if let Ok(mut g) = slot.lock() {
                    g.last_good = Some(frame.clone());
                    g.latest = Some(frame);
                }
            }
            if let Some(cb) = &on_frame {
                cb();
            }
        }
        if buf_pool.len() < 4 {
            buf_pool.push(recycled);
        }
    };

    let mut consecutive_fallback_errors: u32 = 0;

    while !stop.load(Ordering::Relaxed) {
        let idx = active_idx.load(Ordering::Relaxed).min(monitors.len() - 1);
        if idx != last_idx {
            if let Some((rec, _)) = active_recorder.take() {
                let _ = rec.stop();
            }
            last_idx = idx;
            prev_cursor = None;
            last_raw_rgba.clear();
            last_dims = (0, 0);

            let opts = VideoRecorderOptions::default().buffer_pool(frame_pool.clone());
            match monitors[idx].video_recorder_with_native_fps(opts) {
                Ok((rec, rx)) => {
                    if rec.start().is_ok() {
                        if std::env::var_os("ZR_TIMING").is_some() {
                            eprintln!("[zr-cap] monitor #{idx} started native video_recorder (DXGI/SCK)");
                        }
                        active_recorder = Some((rec, rx));
                    }
                }
                Err(err) => {
                    if std::env::var_os("ZR_TIMING").is_some() {
                        eprintln!("[zr-cap] monitor #{idx} native video_recorder unavailable, using fallback: {err}");
                    }
                }
            }
            // Grab one immediate initial frame so the controller sees the desktop instantly
            // even if the screen is completely static before the first DXGI update arrives.
            if let Ok(rgba_img) = monitors[idx].capture_image() {
                let w = rgba_img.width();
                let h = rgba_img.height();
                let raw = rgba_img.into_raw();
                let cur_cursor = cursor_pos.lock().ok().and_then(|g| *g);
                prev_cursor = cur_cursor;
                publish_rgba(&raw, w, h, idx, cur_cursor, &mut seq, &mut buf_pool);
                last_raw_rgba = raw;
                last_dims = (w, h);
            }
        }

        let cur_cursor = cursor_pos.lock().ok().and_then(|g| *g);
        let cursor_moved = cur_cursor != prev_cursor;

        if let Some((_, ref rx)) = active_recorder {
            match rx.recv_timeout(Duration::from_millis(6)) {
                Ok(mut latest) => {
                    // Drain any older queued frames so we always encode the freshest frame
                    // with zero capture queue buildup.
                    while let Ok(newer) = rx.try_recv() {
                        frame_pool.recycle(latest.raw);
                        latest = newer;
                    }
                    if !latest.raw.is_empty() && latest.width > 0 && latest.height > 0 {
                        prev_cursor = cur_cursor;
                        publish_rgba(
                            &latest.raw,
                            latest.width,
                            latest.height,
                            idx,
                            cur_cursor,
                            &mut seq,
                            &mut buf_pool,
                        );
                        // Zero-copy swap into `last_raw_rgba` and recycle the previous buffer
                        // back to the DXGI frame pool (avoids an 8MB memcpy every frame).
                        std::mem::swap(&mut last_raw_rgba, &mut latest.raw);
                        last_dims = (latest.width, latest.height);
                    }
                    frame_pool.recycle(latest.raw);
                    continue;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    // Screen is static, but if the remote cursor moved, re-composite it onto
                    // the cached RGBA frame immediately for 60+ FPS cursor responsiveness.
                    if cursor_moved && !last_raw_rgba.is_empty() && last_dims.0 > 0 {
                        prev_cursor = cur_cursor;
                        publish_rgba(
                            &last_raw_rgba,
                            last_dims.0,
                            last_dims.1,
                            idx,
                            cur_cursor,
                            &mut seq,
                            &mut buf_pool,
                        );
                    }
                    continue;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    if let Some((rec, _)) = active_recorder.take() {
                        let _ = rec.stop();
                    }
                    // Fall through to fallback / re-init on next tick.
                }
            }
        }

        // Fallback path (e.g. if DXGI recorder disconnected during UAC/lock-screen switch).
        let tick_start = Instant::now();
        match monitors[idx].capture_image() {
            Ok(rgba_img) => {
                consecutive_fallback_errors = 0;
                let width = rgba_img.width();
                let height = rgba_img.height();
                let raw = rgba_img.into_raw();
                let fast_sig = fast_sampled_hash(&raw);
                let prev_sig = if !last_raw_rgba.is_empty() {
                    Some(fast_sampled_hash(&last_raw_rgba))
                } else {
                    None
                };
                if cursor_moved || prev_sig != Some(fast_sig) || last_dims != (width, height) {
                    prev_cursor = cur_cursor;
                    publish_rgba(&raw, width, height, idx, cur_cursor, &mut seq, &mut buf_pool);
                    last_raw_rgba = raw;
                    last_dims = (width, height);
                }
                // Periodically retry upgrading back to persistent DXGI/ScreenCaptureKit.
                let opts = VideoRecorderOptions::default().buffer_pool(frame_pool.clone());
                if let Ok((rec, rx)) = monitors[idx].video_recorder_with_native_fps(opts) {
                    if rec.start().is_ok() {
                        active_recorder = Some((rec, rx));
                    }
                }
            }
            Err(_) => {
                consecutive_fallback_errors = consecutive_fallback_errors.saturating_add(1);
                if consecutive_fallback_errors >= 15 {
                    if let Ok(refreshed) = Monitor::all() {
                        let valid: Vec<Monitor> = refreshed
                            .into_iter()
                            .filter(|m| m.width().unwrap_or(0) > 0 && m.height().unwrap_or(0) > 0)
                            .collect();
                        if !valid.is_empty() {
                            monitors = valid;
                            consecutive_fallback_errors = 0;
                            last_idx = usize::MAX;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        }

        let elapsed = tick_start.elapsed();
        if elapsed < Duration::from_millis(16) {
            std::thread::sleep(Duration::from_millis(16) - elapsed);
        }
    }

    if let Some((rec, _)) = active_recorder.take() {
        let _ = rec.stop();
    }
    Ok(())
}

/// Fast strided FNV-1a 64-bit pre-filter hash over raw RGBA bytes so static frames avoid
/// full RGBA->RGB24 conversion on Windows/macOS.
fn fast_sampled_hash(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    let step = (bytes.len() / 2048).max(16) & !7;
    let step = step.max(8);
    let mut i = 0usize;
    while i + 8 <= bytes.len() {
        let word = u64::from_le_bytes([
            bytes[i],
            bytes[i + 1],
            bytes[i + 2],
            bytes[i + 3],
            bytes[i + 4],
            bytes[i + 5],
            bytes[i + 6],
            bytes[i + 7],
        ]);
        hash ^= word;
        hash = hash.wrapping_mul(0x100000001b3);
        i += step;
    }
    hash ^ (bytes.len() as u64)
}

/// Composites a crisp 12x18 white-with-black-outline pointer arrow into `rgb24` at `(cx, cy)`
/// so Windows/macOS `xcap` captures always display the remote host cursor cleanly.
fn draw_arrow_cursor_rgb24(rgb24: &mut [u8], width: u32, height: u32, cx: i32, cy: i32) {
    const ARROW: [&[u8]; 18] = [
        b"#           ",
        b"##          ",
        b"#.#         ",
        b"#..#        ",
        b"#...#       ",
        b"#....#      ",
        b"#.....#     ",
        b"#......#    ",
        b"#.......#   ",
        b"#........#  ",
        b"#.........# ",
        b"#......#####",
        b"#...#..#    ",
        b"#..# #..#   ",
        b"#.#  #..#   ",
        b"##    #..#  ",
        b"#     #..#  ",
        b"       ##   ",
    ];
    let w = width as i32;
    let h = height as i32;
    for (dy, row) in ARROW.iter().enumerate() {
        let py = cy + dy as i32;
        if py < 0 || py >= h {
            continue;
        }
        for (dx, &px_ch) in row.iter().enumerate() {
            if px_ch == b' ' {
                continue;
            }
            let px = cx + dx as i32;
            if px < 0 || px >= w {
                continue;
            }
            let off = ((py as usize) * (width as usize) + (px as usize)) * 3;
            if off + 2 < rgb24.len() {
                let color = if px_ch == b'#' { 16u8 } else { 255u8 };
                rgb24[off] = color;
                rgb24[off + 1] = color;
                rgb24[off + 2] = color;
            }
        }
    }
}
