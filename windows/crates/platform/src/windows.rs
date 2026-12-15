//! Ordinary desktop hooks and injection, adapted from MyKVM (MIT) at
//! 20e00a87615f049291b8821aafbedd7fe67e6e25, src-tauri/src/input.rs,
//! windows_keyboard_capture.rs, and windows_input.rs.

use std::cell::{Cell, RefCell};
use std::io;
use std::mem::size_of;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use mouse_keyboard_core::input::{
    Button, Capture, CaptureGuard, Disposition, Hook, Injection, InputPlatform, Point, Screen, Size,
};
use windows_sys::Win32::Foundation::{SetLastError, POINT, WAIT_FAILED, WAIT_TIMEOUT};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForSystem, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC_EX, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetCursorPos, GetSystemMetrics, MsgWaitForMultipleObjectsEx,
    PeekMessageW, PostThreadMessageW, SetCursorPos, SetWindowsHookExW, UnhookWindowsHookEx,
    HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT,
    MWMO_INPUTAVAILABLE, PM_NOREMOVE, PM_REMOVE, QS_ALLINPUT, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NULL, WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_SYSKEYDOWN, WM_SYSKEYUP,
};

const INPUT_MARKER: usize = 0x4D4B_564D;

#[derive(Default)]
pub struct NativeInput;

impl NativeInput {
    pub fn new() -> Self {
        Self
    }
}

impl InputPlatform for NativeInput {
    fn primary_screen(&self) -> Result<Screen, String> {
        let _dpi = NativeCoordinates::enter()?;
        let monitor = unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..MONITORINFO::default()
        };
        if monitor.is_null() || unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
            return Err(os_error("read the primary monitor"));
        }
        let rect = info.rcMonitor;
        let width = rect.right.saturating_sub(rect.left);
        let height = rect.bottom.saturating_sub(rect.top);
        if width <= 0 || height <= 0 {
            return Err("Windows reported invalid primary monitor bounds".into());
        }
        Ok(Screen {
            id: "windows-primary".into(),
            origin: Point {
                x: rect.left,
                y: rect.top,
            },
            size: Size {
                width: width as u32,
                height: height as u32,
            },
            scale_percent: (unsafe { GetDpiForSystem() } * 100 + 48) / 96,
        })
    }

    fn check_injection(&self) -> Result<(), String> {
        let _dpi = NativeCoordinates::enter()?;
        check_desktop()
    }

    fn capture(&self, hook: Hook) -> Result<Box<dyn CaptureGuard>, String> {
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let worker = thread::Builder::new()
            .name("mouse-keyboard-windows-capture".into())
            .spawn(move || capture_worker(hook, worker_stop, ready_tx))
            .map_err(|error| format!("Could not start Windows input capture: {error}"))?;
        let mut guard = WinCapture {
            stop,
            worker: Some(worker),
            thread_id: 0,
        };
        guard.thread_id = ready_rx
            .recv_timeout(Duration::from_secs(2))
            .map_err(|error| format!("Windows input capture did not become ready: {error}"))??;
        Ok(Box::new(guard))
    }

    fn inject(&self, event: Injection) -> Result<(), String> {
        match event {
            Injection::Move { at, .. } => set_cursor(at),
            Injection::Key { code, down } => send_key(code, down),
            Injection::Button { button, down, at } => {
                let moved = set_cursor(at);
                if down {
                    moved?;
                }
                let flags = match (button, down) {
                    (Button::Left, true) => MOUSEEVENTF_LEFTDOWN,
                    (Button::Left, false) => MOUSEEVENTF_LEFTUP,
                    (Button::Right, true) => MOUSEEVENTF_RIGHTDOWN,
                    (Button::Right, false) => MOUSEEVENTF_RIGHTUP,
                    (Button::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
                    (Button::Middle, false) => MOUSEEVENTF_MIDDLEUP,
                };
                // Always attempt a release even if the preceding reposition failed.
                send_input(mouse_input(flags, 0, 0, 0))
            }
            Injection::Scroll { x, y } => {
                for (delta, flags) in [(y, MOUSEEVENTF_WHEEL), (x, MOUSEEVENTF_HWHEEL)] {
                    if delta != 0 {
                        send_input(mouse_input(flags, delta as u32, 0, 0))?;
                    }
                }
                Ok(())
            }
        }
    }
}

struct NativeCoordinates(DPI_AWARENESS_CONTEXT);

impl NativeCoordinates {
    fn enter() -> Result<Self, String> {
        // The hook reports per-monitor-aware coordinates regardless of the app's
        // DPI settings. Use the same coordinate space for cursor and screen APIs.
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if previous.is_null() {
            Err(os_error("use native display coordinates"))
        } else {
            Ok(Self(previous))
        }
    }
}

impl Drop for NativeCoordinates {
    fn drop(&mut self) {
        unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

fn cursor_position() -> Option<POINT> {
    let mut point = POINT::default();
    (unsafe { GetCursorPos(&mut point) } != 0).then_some(point)
}

fn check_desktop() -> Result<(), String> {
    cursor_position()
        .map(|_| ())
        .ok_or_else(|| os_error("access the current desktop cursor"))
}

fn set_cursor(point: Point) -> Result<(), String> {
    let _dpi = NativeCoordinates::enter()?;
    if unsafe { SetCursorPos(point.x, point.y) } != 0 {
        Ok(())
    } else {
        Err(os_error("move the cursor"))
    }
}

fn send_key(code: u16, down: bool) -> Result<(), String> {
    if !(1..=254).contains(&code) {
        return Err("Invalid Windows virtual key".into());
    }
    let scan = unsafe { MapVirtualKeyW(u32::from(code), MAPVK_VK_TO_VSC_EX) };
    let mut flags = if down { 0 } else { KEYEVENTF_KEYUP };
    if scan >> 8 == 0xE0 {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    send_input(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: code,
                wScan: (scan & 0xFF) as u16,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: INPUT_MARKER,
            },
        },
    })
}

fn mouse_input(flags: u32, data: u32, x: i32, y: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: x,
                dy: y,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: INPUT_MARKER,
            },
        },
    }
}

fn send_input(input: INPUT) -> Result<(), String> {
    unsafe {
        SetLastError(0);
        if SendInput(1, &input, size_of::<INPUT>() as i32) == 1 {
            return Ok(());
        }
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(0) {
        Err("Windows refused input on the current desktop".into())
    } else {
        Err(format!("Windows refused input: {error}"))
    }
}

fn park_cursor(point: Point) -> Result<(), String> {
    // Use a tagged move because capture remains active when parking. Target the
    // middle of each pixel's absolute-coordinate interval.
    let (left, top, width, height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    if width <= 0 || height <= 0 {
        return Err("Windows reported invalid desktop bounds".into());
    }
    let normalize = |value: i32, origin: i32, extent: i32| {
        let offset = i64::from(value.saturating_sub(origin).clamp(0, extent - 1));
        ((offset * 2 + 1) * 32_768 / i64::from(extent)) as i32
    };
    send_input(mouse_input(
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        0,
        normalize(point.x, left, width),
        normalize(point.y, top, height),
    ))
}

fn os_error(operation: &str) -> String {
    format!(
        "Could not {operation} on Windows: {}",
        io::Error::last_os_error()
    )
}

struct WinCapture {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    thread_id: u32,
}

impl CaptureGuard for WinCapture {}

impl Drop for WinCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self
            .worker
            .take()
            .filter(|_| self.thread_id != unsafe { GetCurrentThreadId() })
        {
            if self.thread_id != 0 && !worker.is_finished() {
                unsafe { PostThreadMessageW(self.thread_id, WM_NULL, 0, 0) };
            }
            let _ = worker.join();
        }
    }
}

struct InstalledHook(HHOOK);

impl Drop for InstalledHook {
    fn drop(&mut self) {
        unsafe { UnhookWindowsHookEx(self.0) };
    }
}

struct CallbackState {
    hook: Hook,
    stop: Arc<AtomicBool>,
    failed: Cell<bool>,
    park: Cell<Option<Point>>,
}

thread_local! {
    static CALLBACK: RefCell<Option<CallbackState>> = const { RefCell::new(None) };
}

fn capture_worker(hook: Hook, stop: Arc<AtomicBool>, ready: mpsc::SyncSender<Result<u32, String>>) {
    let mut message = MSG::default();
    let setup = (|| {
        let dpi = NativeCoordinates::enter()?;
        check_desktop()?;
        // Win32 creates a thread's queue on demand. Create it before the
        // installing thread publishes its ID and accepts stop requests.
        unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE) };
        let module = unsafe { GetModuleHandleW(std::ptr::null()) };
        if module.is_null() {
            return Err(os_error("identify the input capture module"));
        }
        let mouse = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0) };
        if mouse.is_null() {
            return Err(os_error("register the mouse hook"));
        }
        let mouse = InstalledHook(mouse);
        let keyboard = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), module, 0) };
        if keyboard.is_null() {
            return Err(os_error("register the keyboard hook"));
        }
        Ok((dpi, mouse, InstalledHook(keyboard)))
    })();
    let (dpi, mouse, keyboard) = match setup {
        Ok(registered) => registered,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    CALLBACK.with(|callback| {
        callback.replace(Some(CallbackState {
            hook,
            stop: Arc::clone(&stop),
            failed: Cell::new(false),
            park: Cell::new(None),
        }));
    });
    if ready.send(Ok(unsafe { GetCurrentThreadId() })).is_ok() {
        pump_messages(&stop, &mut message);
    }
    drop((keyboard, mouse, dpi));
    if let Some(state) = CALLBACK
        .with(|callback| callback.take())
        .filter(|_| !stop.load(Ordering::Acquire))
    {
        let _ = catch_unwind(AssertUnwindSafe(|| (state.hook)(Capture::Lost)));
    }
}

fn pump_messages(stop: &AtomicBool, message: &mut MSG) {
    while !stop.load(Ordering::Acquire) {
        // PeekMessageW dispatches the synchronous hook notifications while it
        // checks for posted messages. Any cursor park is performed afterwards.
        if unsafe { PeekMessageW(message, null_mut(), 0, 0, PM_REMOVE) } != 0 {
            if message.message == WM_QUIT {
                break;
            }
            unsafe { DispatchMessageW(message) };
        }
        let (failed, park) = CALLBACK.with(|callback| {
            let state = callback.borrow();
            state.as_ref().map_or((true, None), |state| {
                (state.failed.get(), state.park.take())
            })
        });
        if failed || stop.load(Ordering::Acquire) {
            break;
        }
        if park.is_some_and(|point| park_cursor(point).is_err()) {
            break;
        }
        let result = unsafe {
            MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 250, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
        };
        // A finite wait also lets shutdown finish if posting a wake-up fails.
        if result == WAIT_FAILED || (result == WAIT_TIMEOUT && cursor_position().is_none()) {
            break;
        }
    }
}

fn handle_capture(event: Option<Capture>) -> bool {
    CALLBACK.with(|callback| {
        let state = callback.borrow();
        let Some(state) = state.as_ref() else {
            return false;
        };
        if state.stop.load(Ordering::Acquire) || state.failed.get() {
            return false;
        }
        let Some(event) = event else {
            state.failed.set(true);
            return false;
        };
        // An unwinding Rust callback must never cross the Win32 hook boundary.
        match catch_unwind(AssertUnwindSafe(|| (state.hook)(event))) {
            Ok(Disposition::Pass) => false,
            Ok(Disposition::Suppress) => true,
            Ok(Disposition::Park(at)) => {
                state.park.set(Some(at));
                true
            }
            Err(_) => {
                state.failed.set(true);
                false
            }
        }
    })
}

unsafe extern "system" fn mouse_hook(code: i32, message: usize, data: isize) -> isize {
    if code == HC_ACTION as i32 && data != 0 {
        // For HC_ACTION Windows supplies a valid MSLLHOOKSTRUCT for this call.
        let event = unsafe { &*(data as *const MSLLHOOKSTRUCT) };
        if event.flags & LLMHF_INJECTED == 0
            && event.dwExtraInfo != INPUT_MARKER
            && handle_mouse(message as u32, event)
        {
            return 1;
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, message, data) }
}

fn handle_mouse(message: u32, event: &MSLLHOOKSTRUCT) -> bool {
    let capture = match message {
        WM_MOUSEMOVE => cursor_position().map(|cursor| Capture::Move {
            at: Point {
                x: event.pt.x,
                y: event.pt.y,
            },
            delta: Point {
                x: event.pt.x.saturating_sub(cursor.x),
                y: event.pt.y.saturating_sub(cursor.y),
            },
        }),
        WM_LBUTTONDOWN | WM_LBUTTONUP => Some(Capture::Button {
            button: Button::Left,
            down: message == WM_LBUTTONDOWN,
        }),
        WM_RBUTTONDOWN | WM_RBUTTONUP => Some(Capture::Button {
            button: Button::Right,
            down: message == WM_RBUTTONDOWN,
        }),
        WM_MBUTTONDOWN | WM_MBUTTONUP => Some(Capture::Button {
            button: Button::Middle,
            down: message == WM_MBUTTONDOWN,
        }),
        WM_MOUSEWHEEL => Some(Capture::Scroll {
            x: 0,
            y: i32::from((event.mouseData >> 16) as i16),
        }),
        WM_MOUSEHWHEEL => Some(Capture::Scroll {
            x: i32::from((event.mouseData >> 16) as i16),
            y: 0,
        }),
        _ => return false,
    };
    handle_capture(capture)
}

unsafe extern "system" fn keyboard_hook(code: i32, message: usize, data: isize) -> isize {
    if code == HC_ACTION as i32 && data != 0 {
        // The native virtual key preserves the left/right modifier variants.
        let event = unsafe { &*(data as *const KBDLLHOOKSTRUCT) };
        if event.flags & LLKHF_INJECTED == 0
            && event.dwExtraInfo != INPUT_MARKER
            && (1..=254).contains(&event.vkCode)
            && matches!(
                message as u32,
                WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP
            )
            && handle_capture(Some(Capture::Key {
                code: event.vkCode as u16,
                down: matches!(message as u32, WM_KEYDOWN | WM_SYSKEYDOWN),
                repeat: matches!(message as u32, WM_KEYDOWN | WM_SYSKEYDOWN)
                    && unsafe {
                        windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(
                            event.vkCode as i32,
                        )
                    } < 0,
            }))
        {
            return 1;
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, message, data) }
}
