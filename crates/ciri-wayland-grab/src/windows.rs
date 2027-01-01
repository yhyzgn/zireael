use std::cell::RefCell;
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

const WH_KEYBOARD_LL: i32 = 13;
const WM_KEYDOWN: usize = 0x0100;
const WM_KEYUP: usize = 0x0101;
const WM_SYSKEYDOWN: usize = 0x0104;
const WM_SYSKEYUP: usize = 0x0105;
const WM_SETICON: u32 = 0x0080;
const ICON_SMALL: usize = 0;
const ICON_BIG: usize = 1;
const IMAGE_ICON: u32 = 1;
const LR_DEFAULTCOLOR: u32 = 0x0000;
const PM_REMOVE: u32 = 0x0001;

const WDA_EXCLUDEFROMCAPTURE: u32 = 0x0000_0011;
const GWL_EXSTYLE: i32 = -20;
const WS_EX_TOPMOST: isize = 0x0000_0008;
const WS_EX_TRANSPARENT: isize = 0x0000_0020;
const WS_EX_TOOLWINDOW: isize = 0x0000_0080;
const WS_EX_LAYERED: isize = 0x0008_0000;
const WS_EX_NOACTIVATE: isize = 0x0800_0000;
const LWA_ALPHA: u32 = 0x0000_0002;
const HWND_TOPMOST: isize = -1;
const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_FRAMECHANGED: u32 = 0x0020;

const VK_TAB: u32 = 0x09;
const VK_ESCAPE: u32 = 0x1B;
const VK_LCONTROL: u32 = 0xA2;
const VK_RCONTROL: u32 = 0xA3;
const VK_LWIN: u32 = 0x5B;
const VK_RWIN: u32 = 0x5C;
const LLKHF_ALTDOWN: u32 = 0x20;

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct Msg {
    hwnd: *mut c_void,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    pt: Point,
}

#[repr(C)]
struct KbdLlHookStruct {
    vk_code: u32,
    scan_code: u32,
    flags: u32,
    time: u32,
    dw_extra_info: usize,
}

type HookProc = unsafe extern "system" fn(i32, usize, isize) -> isize;

#[link(name = "user32")]
extern "system" {
    fn SetWindowsHookExW(
        id_hook: i32,
        lpfn: HookProc,
        hmod: *mut c_void,
        dw_thread_id: u32,
    ) -> *mut c_void;
    fn UnhookWindowsHookEx(hhk: *mut c_void) -> i32;
    fn CallNextHookEx(hhk: *mut c_void, n_code: i32, w_param: usize, l_param: isize) -> isize;
    fn GetForegroundWindow() -> *mut c_void;
    fn GetClientRect(hwnd: *mut c_void, lp_rect: *mut Rect) -> i32;
    fn ClientToScreen(hwnd: *mut c_void, lp_point: *mut Point) -> i32;
    fn ClipCursor(lp_rect: *const Rect) -> i32;
    fn PeekMessageW(
        lp_msg: *mut Msg,
        hwnd: *mut c_void,
        w_msg_filter_min: u32,
        w_msg_filter_max: u32,
        w_remove_msg: u32,
    ) -> i32;
    fn TranslateMessage(lp_msg: *const Msg) -> i32;
    fn DispatchMessageW(lp_msg: *const Msg) -> isize;
    fn GetAsyncKeyState(v_key: i32) -> i16;
    fn ShowCursor(b_show: i32) -> i32;
    fn LoadImageW(
        hinst: *mut c_void,
        name: *const u16,
        img_type: u32,
        cx: i32,
        cy: i32,
        fu_load: u32,
    ) -> *mut c_void;
    fn SendMessageW(hwnd: *mut c_void, msg: u32, w_param: usize, l_param: isize) -> isize;
    fn GetClipboardSequenceNumber() -> u32;
    fn SetWindowDisplayAffinity(hwnd: *mut c_void, dw_affinity: u32) -> i32;
    fn GetWindowLongPtrW(hwnd: *mut c_void, n_index: i32) -> isize;
    fn SetWindowLongPtrW(hwnd: *mut c_void, n_index: i32, dw_new_long: isize) -> isize;
    fn SetLayeredWindowAttributes(
        hwnd: *mut c_void,
        cr_key: u32,
        b_alpha: u8,
        dw_flags: u32,
    ) -> i32;
    fn SetWindowPos(
        hwnd: *mut c_void,
        hwnd_insert_after: *mut c_void,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        u_flags: u32,
    ) -> i32;
}

/// Returns the Win32 clipboard sequence counter (~1µs, zero process spawns) so callers only
/// invoke clipboard read helpers when the OS clipboard actually changed.
pub fn clipboard_sequence_number() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// Marks a privacy curtain window as invisible to DXGI/WGC/GDI screen capture
/// (`WDA_EXCLUDEFROMCAPTURE`) and, when `click_through` is true, makes it topmost,
/// non-activating, and mouse-transparent so remote input reaches the real desktop underneath.
pub fn configure_privacy_curtain_window<W: HasWindowHandle>(window: &W, click_through: bool) -> bool {
    let Ok(handle) = window.window_handle() else {
        return false;
    };
    let RawWindowHandle::Win32(h) = handle.as_raw() else {
        return false;
    };
    let hwnd = h.hwnd.get() as *mut c_void;
    unsafe {
        let excluded = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != 0;
        if click_through {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let next_ex = ex
                | WS_EX_TOPMOST
                | WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_NOACTIVATE
                | WS_EX_TOOLWINDOW;
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next_ex);
            SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
            SetWindowPos(
                hwnd,
                HWND_TOPMOST as *mut c_void,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
        excluded
    }
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
}

enum GrabCmd {
    SetShortcutsInhibit(bool),
    SetPointerConfine(bool),
    Shutdown,
}

struct WinHookCtx {
    target_hwnd: usize,
    inhibit_active: Arc<AtomicBool>,
    confine_active: Arc<AtomicBool>,
    trigger: RightCtrlTrigger,
    on_event: Box<dyn Fn(GrabEvent) + Send>,
}

thread_local! {
    static HOOK_CTX: RefCell<Option<WinHookCtx>> = const { RefCell::new(None) };
}

unsafe extern "system" fn low_level_keyboard_proc(
    n_code: i32,
    w_param: usize,
    l_param: isize,
) -> isize {
    if n_code >= 0 && l_param != 0 {
        let kb = &*(l_param as *const KbdLlHookStruct);
        let is_down = w_param == WM_KEYDOWN || w_param == WM_SYSKEYDOWN;
        let is_up = w_param == WM_KEYUP || w_param == WM_SYSKEYUP;

        let swallow = HOOK_CTX.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let Some(ctx) = borrow.as_mut() else {
                return false;
            };
            let fg = GetForegroundWindow() as usize;
            let focused = fg != 0 && fg == ctx.target_hwnd;
            if !focused {
                ctx.trigger.reset();
                return false;
            }

            // Standalone Right Ctrl (`VK_RCONTROL = 0xA3`) always toggles/releases grab.
            if kb.vk_code == VK_RCONTROL {
                let fired = if is_down {
                    ctx.trigger
                        .on_key(crate::detector::EVDEV_KEY_RIGHTCTRL, true)
                } else if is_up {
                    ctx.trigger
                        .on_key(crate::detector::EVDEV_KEY_RIGHTCTRL, false)
                } else {
                    false
                };
                if fired {
                    let was_inhibit = ctx.inhibit_active.swap(false, Ordering::SeqCst);
                    let was_confine = ctx.confine_active.swap(false, Ordering::SeqCst);
                    if was_confine {
                        let _ = ClipCursor(ptr::null());
                        (ctx.on_event)(GrabEvent::PointerConfineChanged(false));
                    }
                    if was_inhibit {
                        (ctx.on_event)(GrabEvent::ShortcutsInhibitChanged(false));
                    }
                    (ctx.on_event)(GrabEvent::RightCtrlPressed {
                        released_active_grab: was_inhibit || was_confine,
                    });
                    return true;
                }
                return is_down || is_up;
            }

            if !ctx.inhibit_active.load(Ordering::Relaxed) {
                return false;
            }

            // Swallow Windows shell escape hotkeys while grabbed and focused, and forward them
            // directly to the remote host so Win / Alt+Tab / Win+L work seamlessly on the remote OS.
            let alt_down = (kb.flags & LLKHF_ALTDOWN) != 0;
            let ctrl_down = (GetAsyncKeyState(VK_LCONTROL as i32) as u16 & 0x8000) != 0;
            let is_win_key = kb.vk_code == VK_LWIN || kb.vk_code == VK_RWIN;
            let is_alt_tab = alt_down && kb.vk_code == VK_TAB;
            let is_alt_esc = alt_down && kb.vk_code == VK_ESCAPE;
            let is_ctrl_esc = ctrl_down && kb.vk_code == VK_ESCAPE;
            if is_win_key && (is_down || is_up) {
                (ctx.on_event)(GrabEvent::ForwardedKey {
                    keysym: 0xFFEB, // X11 Super_L
                    down: is_down,
                });
                return true;
            }
            if is_alt_tab && (is_down || is_up) {
                if is_down {
                    (ctx.on_event)(GrabEvent::ForwardedKey {
                        keysym: 0xFFE9, // X11 Alt_L
                        down: true,
                    });
                }
                (ctx.on_event)(GrabEvent::ForwardedKey {
                    keysym: 0xFF09, // X11 Tab
                    down: is_down,
                });
                return true;
            }
            if (is_alt_esc || is_ctrl_esc) && (is_down || is_up) {
                (ctx.on_event)(GrabEvent::ForwardedKey {
                    keysym: 0xFF1B, // X11 Escape
                    down: is_down,
                });
                return true;
            }
            false
        });

        if swallow {
            return 1;
        }
    }
    CallNextHookEx(ptr::null_mut(), n_code, w_param, l_param)
}

pub struct WaylandInputGrabber {
    cmd_tx: Sender<GrabCmd>,
    worker: Option<JoinHandle<()>>,
    cursor_hidden: AtomicBool,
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
        let hwnd_usize = match window_handle.as_raw() {
            RawWindowHandle::Win32(h) => h.hwnd.get() as usize,
            _ => return Err(GrabError::NotSupported),
        };

        // Apply embedded executable icon (resource ID 1) to the Win32 window titlebar & taskbar.
        apply_win32_window_icon(hwnd_usize);

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("zr-win32-grab".into())
            .spawn(move || {
                run_win32_grab_worker(hwnd_usize, cmd_rx, on_event);
            })?;

        Ok(Self {
            cmd_tx,
            worker: Some(worker),
            cursor_hidden: AtomicBool::new(false),
        })
    }

    pub fn set_shortcuts_inhibit(&self, enable: bool) {
        let _ = self.cmd_tx.send(GrabCmd::SetShortcutsInhibit(enable));
    }

    pub fn set_pointer_confine(&self, enable: bool) {
        let _ = self.cmd_tx.send(GrabCmd::SetPointerConfine(enable));
    }

    /// Runs directly on the calling UI thread — never uses `AttachThreadInput`, which would
    /// deadlock the Win32 message loop when the window switches between background and foreground.
    pub fn set_cursor_hidden(&self, hidden: bool) {
        let prev = self.cursor_hidden.swap(hidden, Ordering::SeqCst);
        if prev == hidden {
            return;
        }
        unsafe {
            if hidden {
                while ShowCursor(0) >= 0 {}
            } else {
                while ShowCursor(1) < 0 {}
            }
        }
    }
}

impl Drop for WaylandInputGrabber {
    fn drop(&mut self) {
        self.set_cursor_hidden(false);
        let _ = self.cmd_tx.send(GrabCmd::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn apply_win32_window_icon(hwnd_usize: usize) {
    unsafe {
        let hwnd = hwnd_usize as *mut c_void;
        let hinst = GetModuleHandleW(ptr::null());
        if hinst.is_null() {
            return;
        }
        let res_id = 1usize as *const u16;
        let icon_sm = LoadImageW(hinst, res_id, IMAGE_ICON, 16, 16, LR_DEFAULTCOLOR);
        if !icon_sm.is_null() {
            let _ = SendMessageW(hwnd, WM_SETICON, ICON_SMALL, icon_sm as isize);
        }
        let icon_big = LoadImageW(hinst, res_id, IMAGE_ICON, 32, 32, LR_DEFAULTCOLOR);
        if !icon_big.is_null() {
            let _ = SendMessageW(hwnd, WM_SETICON, ICON_BIG, icon_big as isize);
        }
    }
}

fn apply_clip_cursor(hwnd_usize: usize, enable: bool) -> bool {
    unsafe {
        if !enable {
            let _ = ClipCursor(ptr::null());
            return false;
        }
        let hwnd = hwnd_usize as *mut c_void;
        if (GetForegroundWindow() as usize) != hwnd_usize {
            let _ = ClipCursor(ptr::null());
            return false;
        }
        let mut rect = Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetClientRect(hwnd, &mut rect) == 0 {
            return false;
        }
        let mut tl = Point {
            x: rect.left,
            y: rect.top,
        };
        let mut br = Point {
            x: rect.right,
            y: rect.bottom,
        };
        if ClientToScreen(hwnd, &mut tl) == 0 || ClientToScreen(hwnd, &mut br) == 0 {
            return false;
        }
        if br.x <= tl.x + 8 || br.y <= tl.y + 8 {
            return false;
        }
        let screen_rect = Rect {
            left: tl.x,
            top: tl.y,
            right: br.x,
            bottom: br.y,
        };
        ClipCursor(&screen_rect) != 0
    }
}

fn run_win32_grab_worker<F>(hwnd_usize: usize, cmd_rx: Receiver<GrabCmd>, on_event: F)
where
    F: Fn(GrabEvent) + Send + 'static,
{
    let inhibit_active = Arc::new(AtomicBool::new(false));
    let confine_active = Arc::new(AtomicBool::new(false));

    let hook = unsafe {
        SetWindowsHookExW(
            WH_KEYBOARD_LL,
            low_level_keyboard_proc,
            ptr::null_mut(),
            0,
        )
    };
    let hook_ok = !hook.is_null();

    on_event(GrabEvent::Ready(GrabCapabilities {
        shortcuts_inhibit_supported: hook_ok,
        pointer_constraints_supported: true,
        keyboard_bound: hook_ok,
    }));

    HOOK_CTX.with(|cell| {
        *cell.borrow_mut() = Some(WinHookCtx {
            target_hwnd: hwnd_usize,
            inhibit_active: Arc::clone(&inhibit_active),
            confine_active: Arc::clone(&confine_active),
            trigger: RightCtrlTrigger::default(),
            on_event: Box::new(on_event),
        });
    });

    let mut msg = Msg {
        hwnd: ptr::null_mut(),
        message: 0,
        w_param: 0,
        l_param: 0,
        time: 0,
        pt: Point { x: 0, y: 0 },
    };

    let mut shutdown = false;

    while !shutdown {
        // Pump Win32 hook messages immediately so `WH_KEYBOARD_LL` never stalls the OS input queue.
        unsafe {
            while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                GrabCmd::SetShortcutsInhibit(enable) => {
                    let effective = enable && hook_ok;
                    let prev = inhibit_active.swap(effective, Ordering::SeqCst);
                    if prev != effective {
                        emit_on_thread(GrabEvent::ShortcutsInhibitChanged(effective));
                    }
                }
                GrabCmd::SetPointerConfine(enable) => {
                    let clipped = apply_clip_cursor(hwnd_usize, enable);
                    let prev = confine_active.swap(clipped, Ordering::SeqCst);
                    if prev != clipped {
                        emit_on_thread(GrabEvent::PointerConfineChanged(clipped));
                    }
                }
                GrabCmd::Shutdown => {
                    shutdown = true;
                    break;
                }
            }
        }

        if shutdown {
            break;
        }

        // Keep `ClipCursor` synced with window moves/resizes and fail-safe release on focus loss.
        if confine_active.load(Ordering::Relaxed) {
            let still_clipped = apply_clip_cursor(hwnd_usize, true);
            if !still_clipped {
                confine_active.store(false, Ordering::SeqCst);
                emit_on_thread(GrabEvent::PointerConfineChanged(false));
            }
        }

        thread::sleep(Duration::from_millis(12));
    }

    unsafe {
        let _ = ClipCursor(ptr::null());
        if !hook.is_null() {
            let _ = UnhookWindowsHookEx(hook);
        }
    }
    HOOK_CTX.with(|cell| {
        *cell.borrow_mut() = None;
    });
}

fn emit_on_thread(ev: GrabEvent) {
    HOOK_CTX.with(|cell| {
        if let Some(ctx) = cell.borrow().as_ref() {
            (ctx.on_event)(ev);
        }
    });
}
