use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawWindowHandle};

use crate::detector::RightCtrlTrigger;
use crate::{GrabCapabilities, GrabError, GrabEvent};

const K_CG_SESSION_EVENT_TAP: u32 = 1;
const K_CG_HEAD_INSERT_EVENT_TAP: u32 = 0;
const K_CG_EVENT_TAP_OPTION_DEFAULT: u32 = 0;

const K_CG_EVENT_KEY_DOWN: u32 = 10;
const K_CG_EVENT_KEY_UP: u32 = 11;
const K_CG_EVENT_FLAGS_CHANGED: u32 = 12;
const K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;

const K_CG_KEYBOARD_EVENT_KEYCODE: u32 = 9;
const K_CG_EVENT_FLAG_MASK_CONTROL: u64 = 0x0004_0000;
const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 0x0010_0000;

const K_VK_RIGHT_CONTROL: i64 = 62;
const K_VK_TAB: i64 = 48;
const K_VK_SPACE: i64 = 49;
const K_VK_ANSI_H: i64 = 4;
const K_VK_ANSI_Q: i64 = 12;
const K_VK_LEFT_ARROW: i64 = 123;
const K_VK_RIGHT_ARROW: i64 = 124;
const K_VK_DOWN_ARROW: i64 = 125;
const K_VK_UP_ARROW: i64 = 126;

type CGEventTapCallBack = unsafe extern "C" fn(
    proxy: *mut c_void,
    event_type: u32,
    event: *mut c_void,
    user_info: *mut c_void,
) -> *mut c_void;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: CGEventTapCallBack,
        user_info: *mut c_void,
    ) -> *mut c_void;
    fn CGEventTapEnable(tap: *mut c_void, enable: bool);
    fn CGEventGetIntegerValueField(event: *mut c_void, field: u32) -> i64;
    fn CGEventGetFlags(event: *mut c_void) -> u64;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayHideCursor(display: u32) -> i32;
    fn CGDisplayShowCursor(display: u32) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFRunLoopCommonModes: *const c_void;
    fn CFMachPortCreateRunLoopSource(
        allocator: *const c_void,
        port: *mut c_void,
        order: isize,
    ) -> *mut c_void;
    fn CFRunLoopGetCurrent() -> *mut c_void;
    fn CFRunLoopAddSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
    fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, return_after_source_handled: bool) -> i32;
    fn CFRelease(cf: *const c_void);
}

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const std::ffi::c_char) -> *mut c_void;
    fn sel_registerName(name: *const std::ffi::c_char) -> *mut c_void;
    fn objc_msgSend();
}

/// Returns `[[NSPasteboard generalPasteboard] changeCount]` (~1µs, zero subprocess spawns)
/// so macOS clipboard polling only invokes `osascript`/`pbpaste` when the clipboard actually changed.
pub fn clipboard_sequence_number() -> u32 {
    unsafe {
        let cls = objc_getClass(c"NSPasteboard".as_ptr());
        if cls.is_null() {
            return 0;
        }
        let msg_get_obj: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
            std::mem::transmute(objc_msgSend as *const ());
        let msg_get_isize: unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize =
            std::mem::transmute(objc_msgSend as *const ());

        let sel_general = sel_registerName(c"generalPasteboard".as_ptr());
        let pb = msg_get_obj(cls, sel_general);
        if pb.is_null() {
            return 0;
        }
        let sel_count = sel_registerName(c"changeCount".as_ptr());
        msg_get_isize(pb, sel_count) as u32
    }
}

/// Excludes a macOS privacy curtain `NSWindow` from ScreenCaptureKit / CGWindowList capture
/// (`NSWindowSharingNone`) and optionally makes it click-through and screen-saver topmost.
pub fn configure_privacy_curtain_window<W: HasWindowHandle>(window: &W, click_through: bool) -> bool {
    let Ok(handle) = window.window_handle() else {
        return false;
    };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else {
        return false;
    };
    let ns_view = h.ns_view.as_ptr();
    unsafe {
        let msg_get_obj: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
            std::mem::transmute(objc_msgSend as *const ());
        let msg_set_usize: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) =
            std::mem::transmute(objc_msgSend as *const ());
        let msg_set_isize: unsafe extern "C" fn(*mut c_void, *mut c_void, isize) =
            std::mem::transmute(objc_msgSend as *const ());
        let msg_set_bool: unsafe extern "C" fn(*mut c_void, *mut c_void, i8) =
            std::mem::transmute(objc_msgSend as *const ());

        let sel_window = sel_registerName(c"window".as_ptr());
        let ns_window = msg_get_obj(ns_view, sel_window);
        if ns_window.is_null() {
            return false;
        }
        let sel_sharing = sel_registerName(c"setSharingType:".as_ptr());
        msg_set_usize(ns_window, sel_sharing, 0); // NSWindowSharingNone
        if click_through {
            let sel_ignore = sel_registerName(c"setIgnoresMouseEvents:".as_ptr());
            msg_set_bool(ns_window, sel_ignore, 1);
            let sel_level = sel_registerName(c"setLevel:".as_ptr());
            msg_set_isize(ns_window, sel_level, 1000); // NSScreenSaverWindowLevel
        }
        true
    }
}

enum GrabCmd {
    SetShortcutsInhibit(bool),
    SetPointerConfine(bool),
    SetCursorHidden(bool),
    Shutdown,
}

struct MacTapCtx {
    tap: *mut c_void,
    inhibit_active: Arc<AtomicBool>,
    trigger: RightCtrlTrigger,
    on_event: Box<dyn Fn(GrabEvent) + Send>,
}

unsafe extern "C" fn cg_event_tap_callback(
    _proxy: *mut c_void,
    event_type: u32,
    event: *mut c_void,
    user_info: *mut c_void,
) -> *mut c_void {
    if user_info.is_null() {
        return event;
    }
    let ctx = &mut *(user_info as *mut MacTapCtx);

    if event_type == K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT {
        if !ctx.tap.is_null() {
            CGEventTapEnable(ctx.tap, true);
        }
        return event;
    }

    let keycode = CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_KEYCODE);
    let flags = CGEventGetFlags(event);

    // Standalone Right Control (`kVK_RightControl = 62`) toggles/releases grab.
    if event_type == K_CG_EVENT_FLAGS_CHANGED && keycode == K_VK_RIGHT_CONTROL {
        let down = (flags & K_CG_EVENT_FLAG_MASK_CONTROL) != 0;
        if ctx
            .trigger
            .on_key(crate::detector::EVDEV_KEY_RIGHTCTRL, down)
        {
            let was_inhibit = ctx.inhibit_active.swap(false, Ordering::SeqCst);
            if was_inhibit {
                (ctx.on_event)(GrabEvent::ShortcutsInhibitChanged(false));
            }
            (ctx.on_event)(GrabEvent::RightCtrlPressed {
                released_active_grab: was_inhibit,
            });
            return ptr::null_mut();
        }
        return event;
    }

    if !ctx.inhibit_active.load(Ordering::Relaxed) {
        return event;
    }

    if event_type == K_CG_EVENT_KEY_DOWN || event_type == K_CG_EVENT_KEY_UP {
        let cmd_down = (flags & K_CG_EVENT_FLAG_MASK_COMMAND) != 0;
        let ctrl_down = (flags & K_CG_EVENT_FLAG_MASK_CONTROL) != 0;
        let is_system_shortcut = (cmd_down
            && matches!(keycode, K_VK_TAB | K_VK_SPACE | K_VK_ANSI_H | K_VK_ANSI_Q))
            || (ctrl_down
                && matches!(
                    keycode,
                    K_VK_LEFT_ARROW | K_VK_RIGHT_ARROW | K_VK_UP_ARROW | K_VK_DOWN_ARROW
                ));
        if is_system_shortcut {
            return ptr::null_mut();
        }
    }

    event
}

pub struct WaylandInputGrabber {
    cmd_tx: Sender<GrabCmd>,
    worker: Option<JoinHandle<()>>,
}

impl WaylandInputGrabber {
    pub fn attach<W, F>(window: &W, on_event: F) -> Result<Self, GrabError>
    where
        W: HasDisplayHandle + HasWindowHandle,
        F: Fn(GrabEvent) + Send + 'static,
    {
        let window_handle = window
            .window_handle()
            .map_err(|e| GrabError::Handle(e.to_string()))?;
        match window_handle.as_raw() {
            RawWindowHandle::AppKit(_) => {}
            _ => return Err(GrabError::NotSupported),
        }

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("zr-macos-grab".into())
            .spawn(move || {
                run_macos_grab_worker(cmd_rx, on_event);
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

    pub fn set_cursor_hidden(&self, hidden: bool) {
        let _ = self.cmd_tx.send(GrabCmd::SetCursorHidden(hidden));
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

fn run_macos_grab_worker<F>(cmd_rx: Receiver<GrabCmd>, on_event: F)
where
    F: Fn(GrabEvent) + Send + 'static,
{
    let trusted = unsafe { AXIsProcessTrusted() };
    if !trusted {
        on_event(GrabEvent::Ready(GrabCapabilities {
            shortcuts_inhibit_supported: false,
            pointer_constraints_supported: false,
            keyboard_bound: false,
        }));
        while let Ok(cmd) = cmd_rx.recv() {
            if matches!(cmd, GrabCmd::Shutdown) {
                break;
            }
        }
        return;
    }

    let inhibit_active = Arc::new(AtomicBool::new(false));
    let mut ctx = Box::new(MacTapCtx {
        tap: ptr::null_mut(),
        inhibit_active: Arc::clone(&inhibit_active),
        trigger: RightCtrlTrigger::default(),
        on_event: Box::new(on_event),
    });

    let mask: u64 = (1u64 << K_CG_EVENT_KEY_DOWN)
        | (1u64 << K_CG_EVENT_KEY_UP)
        | (1u64 << K_CG_EVENT_FLAGS_CHANGED);

    let tap = unsafe {
        CGEventTapCreate(
            K_CG_SESSION_EVENT_TAP,
            K_CG_HEAD_INSERT_EVENT_TAP,
            K_CG_EVENT_TAP_OPTION_DEFAULT,
            mask,
            cg_event_tap_callback,
            (&mut *ctx as *mut MacTapCtx).cast::<c_void>(),
        )
    };

    if tap.is_null() {
        (ctx.on_event)(GrabEvent::Ready(GrabCapabilities {
            shortcuts_inhibit_supported: false,
            pointer_constraints_supported: false,
            keyboard_bound: false,
        }));
        while let Ok(cmd) = cmd_rx.recv() {
            if matches!(cmd, GrabCmd::Shutdown) {
                break;
            }
        }
        return;
    }

    ctx.tap = tap;
    let source = unsafe { CFMachPortCreateRunLoopSource(ptr::null(), tap, 0) };
    unsafe {
        let rl = CFRunLoopGetCurrent();
        CFRunLoopAddSource(rl, source, kCFRunLoopCommonModes);
        CGEventTapEnable(tap, true);
    }

    (ctx.on_event)(GrabEvent::Ready(GrabCapabilities {
        shortcuts_inhibit_supported: true,
        pointer_constraints_supported: false,
        keyboard_bound: true,
    }));

    let mut shutdown = false;
    let mut cursor_hidden = false;
    while !shutdown {
        unsafe {
            CFRunLoopRunInMode(kCFRunLoopCommonModes, 0.02, true);
        }
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                GrabCmd::SetShortcutsInhibit(enable) => {
                    let prev = inhibit_active.swap(enable, Ordering::SeqCst);
                    if prev != enable {
                        (ctx.on_event)(GrabEvent::ShortcutsInhibitChanged(enable));
                    }
                }
                GrabCmd::SetPointerConfine(_) => {}
                GrabCmd::SetCursorHidden(hidden) => {
                    if hidden && !cursor_hidden {
                        unsafe {
                            let _ = CGDisplayHideCursor(CGMainDisplayID());
                        }
                        cursor_hidden = true;
                    } else if !hidden && cursor_hidden {
                        unsafe {
                            let _ = CGDisplayShowCursor(CGMainDisplayID());
                        }
                        cursor_hidden = false;
                    }
                }
                GrabCmd::Shutdown => {
                    shutdown = true;
                    break;
                }
            }
        }
        thread::sleep(Duration::from_millis(4));
    }

    if cursor_hidden {
        unsafe {
            let _ = CGDisplayShowCursor(CGMainDisplayID());
        }
    }

    unsafe {
        CGEventTapEnable(tap, false);
        if !source.is_null() {
            CFRelease(source);
        }
        CFRelease(tap);
    }
}
