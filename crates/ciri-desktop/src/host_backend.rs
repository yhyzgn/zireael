#[cfg(target_os = "linux")]
mod platform {
    use std::os::fd::AsFd;
    use std::sync::Arc;
    use std::time::Duration;

    use anyhow::{bail, Result};
    use ciri_platform::capture::{LiveFrame, MultiPipeWireCapture};
    use ciri_media::StreamDescriptor;
    use ciri_platform::wayland::{
        open_portal_session, ActivePortalSession, PortalInputController, PortalPersistTarget,
        PortalSessionOptions, PortalStreamInfo, PortalTokenStore,
    };

    fn build_stream_descriptors(streams: &[PortalStreamInfo]) -> Vec<StreamDescriptor> {
        streams
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let (width, height) = s
                    .size
                    .map_or((0, 0), |(w, h)| (w.max(0) as u32, h.max(0) as u32));
                let (pos_x, pos_y) = s.position.unwrap_or((0, 0));
                StreamDescriptor {
                    index: i as u32,
                    node_id: s.node_id,
                    mapping_id: s
                        .mapping_id
                        .clone()
                        .unwrap_or_else(|| format!("stream-{i}")),
                    width,
                    height,
                    pos_x,
                    pos_y,
                }
            })
            .collect()
    }

    pub struct HostBackend {
        portal: ActivePortalSession,
        capture: MultiPipeWireCapture,
        input: PortalInputController,
        descriptors: Vec<StreamDescriptor>,
    }

    impl HostBackend {
        pub async fn open(
            on_frame: Arc<dyn Fn() + Send + Sync>,
        ) -> Result<(Self, Vec<StreamDescriptor>)> {
            let portal = open_portal_session(PortalSessionOptions {
                target: PortalPersistTarget::RemoteDesktop,
                token_file: PortalTokenStore::default_path(),
                allow_persist: true,
                allow_multiple: true,
                response_timeout: Duration::from_secs(120),
            })
            .await?;

            let descriptors = build_stream_descriptors(&portal.report.streams);
            if descriptors.is_empty() {
                portal.close().await;
                bail!("未检测到可用显示器");
            }

            let pw_fd = match portal.pipewire_fd.as_fd().try_clone_to_owned() {
                Ok(fd) => fd,
                Err(err) => {
                    portal.close().await;
                    return Err(err.into());
                }
            };
            let node_ids: Vec<u32> = descriptors.iter().map(|d| d.node_id).collect();
            let capture = match MultiPipeWireCapture::start_with_wake(
                pw_fd,
                node_ids,
                0,
                Some(on_frame),
            ) {
                Ok(cap) => cap,
                Err(err) => {
                    portal.close().await;
                    return Err(err.into());
                }
            };
            let input = portal.input_controller();
            let out_desc = descriptors.clone();
            Ok((
                Self {
                    portal,
                    capture,
                    input,
                    descriptors,
                },
                out_desc,
            ))
        }

        pub fn set_active(&mut self, index: usize) {
            self.capture.set_active(index);
        }

        pub fn try_take_latest(&self, index: usize) -> Result<Option<LiveFrame>> {
            Ok(self.capture.try_take_latest(index)?)
        }

        pub fn last_good(&self, index: usize) -> Result<Option<LiveFrame>> {
            Ok(self.capture.last_good(index)?)
        }

        pub async fn move_pointer_absolute(&mut self, stream_node_id: u32, x: f64, y: f64) {
            let size = self
                .descriptors
                .iter()
                .find(|d| d.node_id == stream_node_id)
                .map(|d| (d.width as i32, d.height as i32));
            let _ = self
                .input
                .move_pointer_absolute(stream_node_id, x, y, size)
                .await;
        }

        pub async fn pointer_button(&mut self, button: i32, down: bool) {
            let _ = self.input.pointer_button(button, down).await;
        }

        pub async fn pointer_axis(&mut self, dx: f64, dy: f64) {
            let _ = self.input.pointer_axis(dx, dy).await;
        }

        pub async fn keyboard_keysym(&mut self, keysym: i32, down: bool) {
            let _ = self.input.keyboard_keysym(keysym, down).await;
        }

        pub async fn release_all(&mut self) {
            self.input.release_all().await;
        }

        pub async fn close(mut self) {
            self.capture.stop();
            self.input.release_all().await;
            self.portal.close().await;
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
mod platform {
    use std::collections::HashSet;
    use std::sync::{mpsc, Arc};

    use anyhow::{bail, Result};
    use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};
    use ciri_platform::capture::{enumerate_monitors, LiveFrame, MultiDesktopCapture};
    use ciri_media::StreamDescriptor;

    const BTN_LEFT: i32 = 0x110;
    const BTN_RIGHT: i32 = 0x111;
    const BTN_MIDDLE: i32 = 0x112;

    enum InputOp {
        MoveAbs(i32, i32),
        Button(Button, bool),
        Scroll(i32, i32),
        Key(Key, bool),
        ReleaseAll,
        Shutdown,
    }

    struct DesktopInputActor {
        tx: mpsc::Sender<InputOp>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl DesktopInputActor {
        fn start() -> Self {
            let (tx, rx) = mpsc::channel::<InputOp>();
            let thread = std::thread::Builder::new()
                .name("zr-desktop-input".into())
                .spawn(move || {
                    let Ok(mut enigo) = Enigo::new(&Settings::default()) else {
                        return;
                    };
                    let mut pressed_keys: HashSet<Key> = HashSet::new();
                    let mut pressed_buttons: HashSet<Button> = HashSet::new();

                    let mut pending_op: Option<InputOp> = None;
                    loop {
                        let op = match pending_op.take() {
                            Some(p) => p,
                            None => match rx.recv() {
                                Ok(o) => o,
                                Err(_) => break,
                            },
                        };
                        match op {
                            InputOp::MoveAbs(mut x, mut y) => {
                                // Coalesce consecutive mouse moves so rapid pointer events
                                // never build a backlog ahead of clicks or keys.
                                while let Ok(next) = rx.try_recv() {
                                    match next {
                                        InputOp::MoveAbs(nx, ny) => {
                                            x = nx;
                                            y = ny;
                                        }
                                        other => {
                                            pending_op = Some(other);
                                            break;
                                        }
                                    }
                                }
                                let _ = enigo.move_mouse(x, y, Coordinate::Abs);
                            }
                            InputOp::Button(btn, down) => {
                                let dir = if down {
                                    pressed_buttons.insert(btn);
                                    Direction::Press
                                } else {
                                    pressed_buttons.remove(&btn);
                                    Direction::Release
                                };
                                let _ = enigo.button(btn, dir);
                            }
                            InputOp::Scroll(dx, dy) => {
                                if dy != 0 {
                                    let _ = enigo.scroll(dy, Axis::Vertical);
                                }
                                if dx != 0 {
                                    let _ = enigo.scroll(dx, Axis::Horizontal);
                                }
                            }
                            InputOp::Key(key, down) => {
                                let dir = if down {
                                    pressed_keys.insert(key);
                                    Direction::Press
                                } else {
                                    pressed_keys.remove(&key);
                                    Direction::Release
                                };
                                let _ = enigo.key(key, dir);
                            }
                            InputOp::ReleaseAll => {
                                release_held(&mut enigo, &mut pressed_keys, &mut pressed_buttons);
                            }
                            InputOp::Shutdown => {
                                release_held(&mut enigo, &mut pressed_keys, &mut pressed_buttons);
                                break;
                            }
                        }
                    }
                    release_held(&mut enigo, &mut pressed_keys, &mut pressed_buttons);
                })
                .ok();
            Self { tx, thread }
        }

        fn send(&self, op: InputOp) {
            let _ = self.tx.send(op);
        }

        fn shutdown(&mut self) {
            let _ = self.tx.send(InputOp::Shutdown);
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }

    impl Drop for DesktopInputActor {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    fn release_held(
        enigo: &mut Enigo,
        keys: &mut HashSet<Key>,
        buttons: &mut HashSet<Button>,
    ) {
        for key in keys.drain() {
            let _ = enigo.key(key, Direction::Release);
        }
        for btn in buttons.drain() {
            let _ = enigo.button(btn, Direction::Release);
        }
    }

    fn map_button(button: i32) -> Option<Button> {
        match button {
            BTN_LEFT => Some(Button::Left),
            BTN_RIGHT => Some(Button::Right),
            BTN_MIDDLE => Some(Button::Middle),
            _ => None,
        }
    }

    fn map_x11_keysym(keysym: i32) -> Option<Key> {
        let special = match keysym {
            0xFF0D => Some(Key::Return),
            0xFF09 => Some(Key::Tab),
            0xFF08 => Some(Key::Backspace),
            0xFF1B => Some(Key::Escape),
            0xFFFF => Some(Key::Delete),
            0xFF50 => Some(Key::Home),
            0xFF57 => Some(Key::End),
            0xFF55 => Some(Key::PageUp),
            0xFF56 => Some(Key::PageDown),
            0xFF51 => Some(Key::LeftArrow),
            0xFF52 => Some(Key::UpArrow),
            0xFF53 => Some(Key::RightArrow),
            0xFF54 => Some(Key::DownArrow),
            0x0020 => Some(Key::Space),
            0xFFBE => Some(Key::F1),
            0xFFBF => Some(Key::F2),
            0xFFC0 => Some(Key::F3),
            0xFFC1 => Some(Key::F4),
            0xFFC2 => Some(Key::F5),
            0xFFC3 => Some(Key::F6),
            0xFFC4 => Some(Key::F7),
            0xFFC5 => Some(Key::F8),
            0xFFC6 => Some(Key::F9),
            0xFFC7 => Some(Key::F10),
            0xFFC8 => Some(Key::F11),
            0xFFC9 => Some(Key::F12),
            0xFFE5 => Some(Key::CapsLock),
            0xFFE3 | 0xFFE4 => Some(Key::Control),
            0xFFE1 | 0xFFE2 => Some(Key::Shift),
            0xFFE9 | 0xFFEA => Some(Key::Alt),
            0xFFEB | 0xFFEC => Some(Key::Meta),
            #[cfg(target_os = "windows")]
            0xFF63 => Some(Key::Insert),
            #[cfg(target_os = "windows")]
            0xFF61 => Some(Key::PrintScr),
            _ => None,
        };
        if special.is_some() {
            return special;
        }
        if (0x20..=0x7E).contains(&keysym) {
            return char::from_u32(keysym as u32).map(Key::Unicode);
        }
        let u = keysym as u32;
        if (u & 0x0100_0000) != 0 {
            let cp = u & 0x00FF_FFFF;
            return char::from_u32(cp).map(Key::Unicode);
        }
        None
    }

    pub struct HostBackend {
        capture: MultiDesktopCapture,
        input: DesktopInputActor,
        descriptors: Vec<StreamDescriptor>,
    }

    impl HostBackend {
        pub async fn open(
            on_frame: Arc<dyn Fn() + Send + Sync>,
        ) -> Result<(Self, Vec<StreamDescriptor>)> {
            let monitors = tokio::task::spawn_blocking(enumerate_monitors)
                .await
                .map_err(|e| anyhow::anyhow!("monitor enumeration task failed: {e}"))??;
            if monitors.is_empty() {
                bail!("未检测到可用显示器（请检查系统录屏权限）");
            }
            let descriptors: Vec<StreamDescriptor> = monitors
                .iter()
                .map(|m| StreamDescriptor {
                    index: m.index,
                    node_id: m.node_id,
                    mapping_id: m.name.clone(),
                    width: m.width,
                    height: m.height,
                    pos_x: m.pos_x,
                    pos_y: m.pos_y,
                })
                .collect();

            let capture = MultiDesktopCapture::start_with_wake(
                descriptors.len(),
                0,
                Some(on_frame),
            )?;
            let input = DesktopInputActor::start();
            let out_desc = descriptors.clone();
            Ok((
                Self {
                    capture,
                    input,
                    descriptors,
                },
                out_desc,
            ))
        }

        pub fn set_active(&mut self, index: usize) {
            self.capture.set_active(index);
        }

        pub fn try_take_latest(&self, index: usize) -> Result<Option<LiveFrame>> {
            Ok(self.capture.try_take_latest(index)?)
        }

        pub fn last_good(&self, index: usize) -> Result<Option<LiveFrame>> {
            Ok(self.capture.last_good(index)?)
        }

        pub async fn move_pointer_absolute(&mut self, stream_node_id: u32, x: f64, y: f64) {
            let (desc_idx, ox, oy, max_w, max_h) = self
                .descriptors
                .iter()
                .find(|d| d.node_id == stream_node_id)
                .or_else(|| self.descriptors.first())
                .map_or((0usize, 0, 0, i32::MAX, i32::MAX), |d| {
                    (
                        d.index as usize,
                        d.pos_x,
                        d.pos_y,
                        d.width.saturating_sub(1) as i32,
                        d.height.saturating_sub(1) as i32,
                    )
                });
            let lx = (x.round() as i32).clamp(0, max_w.max(0));
            let ly = (y.round() as i32).clamp(0, max_h.max(0));
            self.capture.set_cursor_pos(desc_idx, lx, ly);
            self.input.send(InputOp::MoveAbs(ox + lx, oy + ly));
        }

        pub async fn pointer_button(&mut self, button: i32, down: bool) {
            if let Some(btn) = map_button(button) {
                self.input.send(InputOp::Button(btn, down));
            }
        }

        pub async fn pointer_axis(&mut self, dx: f64, dy: f64) {
            // Convert portal pixel-ish scroll delta to platform wheel clicks.
            let step = |v: f64| -> i32 {
                if v.abs() < 0.01 {
                    0
                } else {
                    let s = (v / 15.0).round() as i32;
                    if s == 0 {
                        if v > 0.0 { 1 } else { -1 }
                    } else {
                        s
                    }
                }
            };
            // On Windows/macOS enigo vertical scroll: negative scrolls down, positive scrolls up
            // (matching standard wheel delta; flip if needed).
            let sx = step(dx);
            let sy = step(-dy);
            if sx != 0 || sy != 0 {
                self.input.send(InputOp::Scroll(sx, sy));
            }
        }

        pub async fn keyboard_keysym(&mut self, keysym: i32, down: bool) {
            if let Some(key) = map_x11_keysym(keysym) {
                self.input.send(InputOp::Key(key, down));
            }
        }

        pub async fn release_all(&mut self) {
            self.input.send(InputOp::ReleaseAll);
        }

        pub async fn close(mut self) {
            self.capture.stop();
            self.input.shutdown();
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
mod platform {
    use std::sync::Arc;

    use anyhow::{bail, Result};
    use ciri_platform::capture::LiveFrame;
    use ciri_media::StreamDescriptor;

    pub struct HostBackend;

    impl HostBackend {
        pub async fn open(
            _on_frame: Arc<dyn Fn() + Send + Sync>,
        ) -> Result<(Self, Vec<StreamDescriptor>)> {
            bail!("当前操作系统暂不支持桌面画面采集")
        }

        pub fn set_active(&mut self, _index: usize) {}

        pub fn try_take_latest(&self, _index: usize) -> Result<Option<LiveFrame>> {
            Ok(None)
        }

        pub fn last_good(&self, _index: usize) -> Result<Option<LiveFrame>> {
            Ok(None)
        }

        pub async fn move_pointer_absolute(&mut self, _stream_node_id: u32, _x: f64, _y: f64) {}

        pub async fn pointer_button(&mut self, _button: i32, _down: bool) {}

        pub async fn pointer_axis(&mut self, _dx: f64, _dy: f64) {}

        pub async fn keyboard_keysym(&mut self, _keysym: i32, _down: bool) {}

        pub async fn release_all(&mut self) {}

        pub async fn close(self) {}
    }
}

pub use platform::HostBackend;
