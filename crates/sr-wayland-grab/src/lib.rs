//! Isolated Wayland input-grab bridge for `zwp_keyboard_shortcuts_inhibit_manager_v1`,
//! `zwp_pointer_constraints_v1`, and standalone Right-Ctrl (`KEY_RIGHTCTRL = 97`) detection.
//!
//! This crate intentionally isolates the minimal foreign `wl_display` / `wl_surface` FFI bridge so
//! every other crate in the workspace keeps `unsafe_code = "forbid"`.

pub mod detector;

use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use thiserror::Error;
use wayland_backend::client::ObjectId;
use wayland_backend::sys::client::Backend;
use wayland_client::protocol::wl_keyboard::{self, KeyState, WlKeyboard};
use wayland_client::protocol::wl_pointer::{self, WlPointer};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, Capability, WlSeat};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1;
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibitor_v1::{
    self, ZwpKeyboardShortcutsInhibitorV1,
};
use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_confined_pointer_v1::{
    self, ZwpConfinedPointerV1,
};
use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_pointer_constraints_v1::{
    Lifetime, ZwpPointerConstraintsV1,
};

use crate::detector::RightCtrlTrigger;

#[derive(Debug, Error)]
pub enum GrabError {
    #[error("window does not expose a Wayland display/surface handle")]
    NotWayland,
    #[error("failed to extract raw window handle: {0}")]
    Handle(String),
    #[error("failed to spawn wayland grab worker thread: {0}")]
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
}

enum GrabCmd {
    SetShortcutsInhibit(bool),
    SetPointerConfine(bool),
    Shutdown,
}

/// Handle to the private Wayland event-queue worker attached to a GPUI Wayland window.
pub struct WaylandInputGrabber {
    cmd_tx: Sender<GrabCmd>,
    worker: Option<JoinHandle<()>>,
}

impl WaylandInputGrabber {
    /// Attaches a private `wl_event_queue` worker to `window`'s `wl_display` and `wl_surface`.
    /// Events (`GrabEvent`) are pushed via `on_event` (must be non-blocking).
    pub fn attach<W, F>(window: &W, on_event: F) -> Result<Self, GrabError>
    where
        W: HasDisplayHandle + HasWindowHandle,
        F: Fn(GrabEvent) + Send + 'static,
    {
        let display_handle = window
            .display_handle()
            .map_err(|e| GrabError::Handle(e.to_string()))?;
        let window_handle = window
            .window_handle()
            .map_err(|e| GrabError::Handle(e.to_string()))?;

        let display_addr = match display_handle.as_raw() {
            RawDisplayHandle::Wayland(h) => h.display.as_ptr() as usize,
            _ => return Err(GrabError::NotWayland),
        };
        let surface_addr = match window_handle.as_raw() {
            RawWindowHandle::Wayland(h) => h.surface.as_ptr() as usize,
            _ => return Err(GrabError::NotWayland),
        };

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("sr-wayland-grab".into())
            .spawn(move || {
                run_grab_worker(display_addr, surface_addr, cmd_rx, on_event);
            })?;

        Ok(Self {
            cmd_tx,
            worker: Some(worker),
        })
    }

    pub fn set_shortcuts_inhibit(&self, enable: bool) {
        let _ = self.cmd_tx.send(GrabCmd::SetShortcutsInhibit(enable));
    }

    pub fn set_pointer_confine(&self, enable: bool) {
        let _ = self.cmd_tx.send(GrabCmd::SetPointerConfine(enable));
    }
}

impl Drop for WaylandInputGrabber {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(GrabCmd::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

struct GrabState<F> {
    surface: WlSurface,
    seat: Option<WlSeat>,
    keyboard: Option<WlKeyboard>,
    pointer: Option<WlPointer>,
    shortcuts_mgr: Option<ZwpKeyboardShortcutsInhibitManagerV1>,
    pointer_mgr: Option<ZwpPointerConstraintsV1>,
    inhibitor: Option<ZwpKeyboardShortcutsInhibitorV1>,
    confined_pointer: Option<ZwpConfinedPointerV1>,
    trigger: RightCtrlTrigger,
    debug: bool,
    on_event: F,
}

impl<F: Fn(GrabEvent) + 'static> GrabState<F> {
    fn capabilities(&self) -> GrabCapabilities {
        GrabCapabilities {
            shortcuts_inhibit_supported: self.shortcuts_mgr.is_some() && self.seat.is_some(),
            pointer_constraints_supported: self.pointer_mgr.is_some() && self.pointer.is_some(),
            keyboard_bound: self.keyboard.is_some(),
        }
    }

    fn set_shortcuts_inhibit(&mut self, enable: bool, qh: &QueueHandle<Self>) {
        if enable {
            if self.inhibitor.is_some() {
                return;
            }
            if let (Some(mgr), Some(seat)) = (&self.shortcuts_mgr, &self.seat) {
                let inh = mgr.inhibit_shortcuts(&self.surface, seat, qh, ());
                self.inhibitor = Some(inh);
            }
        } else if let Some(inh) = self.inhibitor.take() {
            inh.destroy();
            (self.on_event)(GrabEvent::ShortcutsInhibitChanged(false));
        }
    }

    fn set_pointer_confine(&mut self, enable: bool, qh: &QueueHandle<Self>) {
        if enable {
            if self.confined_pointer.is_some() {
                return;
            }
            if let (Some(mgr), Some(pointer)) = (&self.pointer_mgr, &self.pointer) {
                let confined = mgr.confine_pointer(
                    &self.surface,
                    pointer,
                    None,
                    Lifetime::Persistent,
                    qh,
                    (),
                );
                self.confined_pointer = Some(confined);
            }
        } else if let Some(confined) = self.confined_pointer.take() {
            confined.destroy();
            (self.on_event)(GrabEvent::PointerConfineChanged(false));
        }
    }

    fn cleanup(&mut self) {
        if let Some(inh) = self.inhibitor.take() {
            inh.destroy();
        }
        if let Some(confined) = self.confined_pointer.take() {
            confined.destroy();
        }
        if let Some(kb) = self.keyboard.take() {
            kb.release();
        }
        if let Some(ptr) = self.pointer.take() {
            ptr.release();
        }
    }
}

fn run_grab_worker<F: Fn(GrabEvent) + Send + 'static>(
    display_addr: usize,
    surface_addr: usize,
    cmd_rx: mpsc::Receiver<GrabCmd>,
    on_event: F,
) {
    // SAFETY: `display_addr` and `surface_addr` were extracted from the live GPUI `WaylandWindow`
    // that owns `WaylandInputGrabber`; `Drop` joins this worker thread before the window closes.
    // `Backend::from_foreign_display` creates a private `wl_event_queue` and does NOT close
    // `wl_display` on drop. `ObjectId::from_ptr` validates the `wl_surface` interface class and
    // does NOT send `wl_surface.destroy` when the handle is dropped.
    let (conn, surface) = unsafe {
        let backend = Backend::from_foreign_display(display_addr as *mut _);
        let conn = Connection::from_backend(backend);
        let Ok(surface_id) = ObjectId::from_ptr(WlSurface::interface(), surface_addr as *mut _)
        else {
            return;
        };
        let Ok(surface) = WlSurface::from_id(&conn, surface_id) else {
            return;
        };
        (conn, surface)
    };

    let mut queue = conn.new_event_queue::<GrabState<F>>();
    let qh = queue.handle();
    let display = conn.display();
    let _registry = display.get_registry(&qh, ());

    let mut state = GrabState {
        surface,
        seat: None,
        keyboard: None,
        pointer: None,
        shortcuts_mgr: None,
        pointer_mgr: None,
        inhibitor: None,
        confined_pointer: None,
        trigger: RightCtrlTrigger::default(),
        debug: std::env::var_os("SR_GRAB_DEBUG").is_some()
            || std::env::var_os("SR_TIMING").is_some(),
        on_event,
    };

    // Two roundtrips: first discovers globals (seat + managers), second receives seat capabilities.
    if queue.roundtrip(&mut state).is_err() {
        return;
    }
    let _ = queue.roundtrip(&mut state);
    let caps = state.capabilities();
    if state.debug {
        eprintln!("[sr-grab] ready caps={caps:?}");
    }
    (state.on_event)(GrabEvent::Ready(caps));

    let mut should_stop = false;
    while !should_stop {
        match cmd_rx.recv_timeout(Duration::from_millis(12)) {
            Ok(cmd) => {
                apply_cmd(cmd, &mut state, &qh, &mut should_stop);
                while let Ok(next) = cmd_rx.try_recv() {
                    apply_cmd(next, &mut state, &qh, &mut should_stop);
                }
                let _ = conn.flush();
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if queue.dispatch_pending(&mut state).is_err() {
            break;
        }
    }

    state.cleanup();
    let _ = conn.flush();
}

fn apply_cmd<F: Fn(GrabEvent) + 'static>(
    cmd: GrabCmd,
    state: &mut GrabState<F>,
    qh: &QueueHandle<GrabState<F>>,
    should_stop: &mut bool,
) {
    match cmd {
        GrabCmd::SetShortcutsInhibit(enable) => state.set_shortcuts_inhibit(enable, qh),
        GrabCmd::SetPointerConfine(enable) => state.set_pointer_confine(enable, qh),
        GrabCmd::Shutdown => *should_stop = true,
    }
}

impl<F: Fn(GrabEvent) + 'static> Dispatch<WlRegistry, ()> for GrabState<F> {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_seat" if state.seat.is_none() => {
                    let seat = registry.bind::<WlSeat, _, _>(name, version.min(7), qh, ());
                    state.seat = Some(seat);
                }
                "zwp_keyboard_shortcuts_inhibit_manager_v1" if state.shortcuts_mgr.is_none() => {
                    let mgr = registry.bind::<ZwpKeyboardShortcutsInhibitManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    );
                    state.shortcuts_mgr = Some(mgr);
                }
                "zwp_pointer_constraints_v1" if state.pointer_mgr.is_none() => {
                    let mgr = registry.bind::<ZwpPointerConstraintsV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    );
                    state.pointer_mgr = Some(mgr);
                }
                _ => {}
            }
        }
    }
}

impl<F: Fn(GrabEvent) + 'static> Dispatch<WlSeat, ()> for GrabState<F> {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
            if caps.contains(Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
        }
    }
}

impl<F: Fn(GrabEvent) + 'static> Dispatch<WlKeyboard, ()> for GrabState<F> {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(key_state),
                ..
            } => {
                let pressed = matches!(key_state, KeyState::Pressed);
                if state.trigger.on_key(key, pressed) {
                    let had_grab =
                        state.inhibitor.is_some() || state.confined_pointer.is_some();
                    if had_grab {
                        // Immediately release Wayland grab right inside the Wayland worker thread
                        // so keyboard shortcuts and mouse confinement ungrab in <1ms regardless of UI load.
                        state.set_shortcuts_inhibit(false, qh);
                        state.set_pointer_confine(false, qh);
                        let _ = conn.flush();
                    }
                    if state.debug {
                        eprintln!("[sr-grab] right_ctrl pressed had_grab={had_grab}");
                    }
                    (state.on_event)(GrabEvent::RightCtrlPressed {
                        released_active_grab: had_grab,
                    });
                }
            }
            wl_keyboard::Event::Leave { .. } => {
                state.trigger.reset();
            }
            _ => {}
        }
    }
}

impl<F: Fn(GrabEvent) + 'static> Dispatch<WlPointer, ()> for GrabState<F> {
    fn event(
        _: &mut Self,
        _: &WlPointer,
        _: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl<F: Fn(GrabEvent) + 'static> Dispatch<ZwpKeyboardShortcutsInhibitManagerV1, ()> for GrabState<F> {
    fn event(
        _: &mut Self,
        _: &ZwpKeyboardShortcutsInhibitManagerV1,
        _: wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibit_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl<F: Fn(GrabEvent) + 'static> Dispatch<ZwpKeyboardShortcutsInhibitorV1, ()> for GrabState<F> {
    fn event(
        state: &mut Self,
        _: &ZwpKeyboardShortcutsInhibitorV1,
        event: zwp_keyboard_shortcuts_inhibitor_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Active => {
                if state.debug {
                    eprintln!("[sr-grab] shortcuts_inhibit=Active");
                }
                (state.on_event)(GrabEvent::ShortcutsInhibitChanged(true));
            }
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Inactive => {
                if state.debug {
                    eprintln!("[sr-grab] shortcuts_inhibit=Inactive");
                }
                (state.on_event)(GrabEvent::ShortcutsInhibitChanged(false));
            }
            _ => {}
        }
    }
}

impl<F: Fn(GrabEvent) + 'static> Dispatch<ZwpPointerConstraintsV1, ()> for GrabState<F> {
    fn event(
        _: &mut Self,
        _: &ZwpPointerConstraintsV1,
        _: wayland_protocols::wp::pointer_constraints::zv1::client::zwp_pointer_constraints_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl<F: Fn(GrabEvent) + 'static> Dispatch<ZwpConfinedPointerV1, ()> for GrabState<F> {
    fn event(
        state: &mut Self,
        _: &ZwpConfinedPointerV1,
        event: zwp_confined_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_confined_pointer_v1::Event::Confined => {
                if state.debug {
                    eprintln!("[sr-grab] pointer_confine=Confined");
                }
                (state.on_event)(GrabEvent::PointerConfineChanged(true));
            }
            zwp_confined_pointer_v1::Event::Unconfined => {
                if state.debug {
                    eprintln!("[sr-grab] pointer_confine=Unconfined");
                }
                (state.on_event)(GrabEvent::PointerConfineChanged(false));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::NonNull;
    use std::sync::mpsc;
    use wayland_client::protocol::wl_compositor::WlCompositor;

    struct DummyHost {
        compositor: Option<WlCompositor>,
    }

    impl Dispatch<WlRegistry, ()> for DummyHost {
        fn event(
            state: &mut Self,
            registry: &WlRegistry,
            event: wl_registry::Event,
            _: &(),
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global {
                name,
                interface,
                version,
            } = event
            {
                if interface == "wl_compositor" && state.compositor.is_none() {
                    state.compositor =
                        Some(registry.bind::<WlCompositor, _, _>(name, version.min(4), qh, ()));
                }
            }
        }
    }

    impl Dispatch<WlCompositor, ()> for DummyHost {
        fn event(
            _: &mut Self,
            _: &WlCompositor,
            _: wayland_client::protocol::wl_compositor::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<WlSurface, ()> for DummyHost {
        fn event(
            _: &mut Self,
            _: &WlSurface,
            _: wayland_client::protocol::wl_surface::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    struct RawHandles {
        display: NonNull<std::ffi::c_void>,
        surface: NonNull<std::ffi::c_void>,
    }

    impl HasDisplayHandle for RawHandles {
        fn display_handle(
            &self,
        ) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
            let h = raw_window_handle::WaylandDisplayHandle::new(self.display);
            Ok(unsafe { raw_window_handle::DisplayHandle::borrow_raw(h.into()) })
        }
    }

    impl HasWindowHandle for RawHandles {
        fn window_handle(
            &self,
        ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
            let h = raw_window_handle::WaylandWindowHandle::new(self.surface);
            Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(h.into()) })
        }
    }

    #[test]
    fn attaches_to_live_wayland_display_when_available() {
        let Ok(host_conn) = Connection::connect_to_env() else {
            return;
        };
        let mut host_q = host_conn.new_event_queue::<DummyHost>();
        let host_qh = host_q.handle();
        let _reg = host_conn.display().get_registry(&host_qh, ());
        let mut host_state = DummyHost { compositor: None };
        host_q.roundtrip(&mut host_state).unwrap();
        let comp = host_state.compositor.as_ref().unwrap();
        let surface = comp.create_surface(&host_qh, ());
        host_q.roundtrip(&mut host_state).unwrap();

        let display_ptr =
            NonNull::new(host_conn.backend().display_ptr() as *mut std::ffi::c_void).unwrap();
        let surface_ptr =
            NonNull::new(surface.id().as_ptr() as *mut std::ffi::c_void).unwrap();
        let raw = RawHandles {
            display: display_ptr,
            surface: surface_ptr,
        };

        let (tx, rx) = mpsc::channel();
        let grabber = WaylandInputGrabber::attach(&raw, move |ev| {
            let _ = tx.send(ev);
        })
        .unwrap();

        let ev = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        eprintln!("[live-wayland-grab-test] got event: {ev:?}");
        match ev {
            GrabEvent::Ready(caps) => {
                assert!(caps.keyboard_bound, "expected wl_keyboard bound");
            }
            other => panic!("expected Ready, got {other:?}"),
        }

        // Exercise toggle on/off without protocol error.
        grabber.set_shortcuts_inhibit(true);
        grabber.set_pointer_confine(true);
        std::thread::sleep(Duration::from_millis(50));
        let _ = host_q.dispatch_pending(&mut host_state);
        grabber.set_shortcuts_inhibit(false);
        grabber.set_pointer_confine(false);
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            host_conn.protocol_error().is_none(),
            "wayland protocol error: {:?}",
            host_conn.protocol_error()
        );
        drop(grabber);
    }
}
