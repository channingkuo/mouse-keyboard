//! Receives clipboard transfer updates on the tray thread.

use crate::desktop::{t, wide};
use mouse_keyboard_core::{clipboard::ClipboardProgress, Language};
use std::{
    io, ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};
use windows_sys::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM},
    Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, COLOR_WINDOW, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
    },
    UI::{
        Controls::{
            InitCommonControlsEx, ICC_PROGRESS_CLASS, INITCOMMONCONTROLSEX, PBM_SETPOS,
            PROGRESS_CLASSW,
        },
        HiDpi::GetDpiForWindow,
        WindowsAndMessaging::*,
    },
};

pub(crate) const UPDATE: u32 = WM_APP + 5;
pub(crate) const CANCEL: u32 = WM_APP + 6;
const CANCEL_ID: usize = 1;

#[derive(Default)]
struct State {
    ticket: usize,
    value: Option<ClipboardProgress>,
    cancelled: bool,
}

pub(crate) struct Inbox {
    owner: usize,
    pending: AtomicBool,
    state: Mutex<State>,
}

impl Inbox {
    pub(crate) fn new(owner: usize) -> Self {
        Self {
            owner,
            pending: AtomicBool::new(false),
            state: Mutex::new(State::default()),
        }
    }

    pub(crate) fn publish(&self, progress: Option<ClipboardProgress>) -> bool {
        let mut state = self.state.lock().unwrap();
        if progress.is_some() && state.value.is_none() {
            state.ticket = state.ticket.wrapping_add(1);
            state.cancelled = false;
        }
        let changed = progress != state.value;
        state.value = progress;
        if changed
            && !self.pending.swap(true, Ordering::AcqRel)
            && unsafe { PostMessageW(self.owner as HWND, UPDATE, 0, 0) } == 0
        {
            self.pending.store(false, Ordering::Release);
        }
        progress.is_some() && state.cancelled
    }

    pub(crate) fn cancel(&self, ticket: usize) {
        let mut state = self.state.lock().unwrap();
        if state.ticket == ticket && state.value.is_some() {
            state.cancelled = true;
        }
    }

    fn consume(&self) -> Option<(usize, ClipboardProgress)> {
        let state = self.state.lock().unwrap();
        self.pending.store(false, Ordering::Release);
        state
            .value
            .filter(|_| !state.cancelled)
            .map(|value| (state.ticket, value))
    }
}

pub(crate) struct Panel {
    hwnd: HWND,
    bar: HWND,
    ticket: usize,
    cancel_message: u32,
}

impl Panel {
    pub(crate) fn register(instance: HINSTANCE) -> io::Result<()> {
        let controls = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_PROGRESS_CLASS,
        };
        if unsafe { InitCommonControlsEx(&controls) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let name = wide("MouseKeyboardClipboardProgress");
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hbrBackground: (COLOR_WINDOW + 1) as _,
            cbWndExtra: std::mem::size_of::<isize>() as i32,
            lpszClassName: name.as_ptr(),
            ..Default::default()
        };
        if unsafe { RegisterClassW(&class) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn new(
        owner: HWND,
        instance: HINSTANCE,
        language: Language,
        ticket: usize,
        title: &str,
        cancel_message: u32,
    ) -> io::Result<Self> {
        let foreground = unsafe { GetForegroundWindow() };
        let dpi = unsafe { GetDpiForWindow(foreground) }.max(96);
        let scale = |size: i32| size * dpi as i32 / 96;
        let w = scale(290);
        let h = scale(124);
        let mut monitor = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let monitor_handle = unsafe { MonitorFromWindow(foreground, MONITOR_DEFAULTTOPRIMARY) };
        let (x, y) = if unsafe { GetMonitorInfoW(monitor_handle, &mut monitor) } != 0 {
            (
                monitor.rcWork.right - w - scale(20),
                monitor.rcWork.bottom - h - scale(20),
            )
        } else {
            (CW_USEDEFAULT, CW_USEDEFAULT)
        };
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
                wide("MouseKeyboardClipboardProgress").as_ptr(),
                wide(title).as_ptr(),
                WS_POPUP | WS_CAPTION | WS_SYSMENU,
                x,
                y,
                w,
                h,
                owner,
                ptr::null_mut(),
                instance,
                ptr::null(),
            )
        };
        if hwnd.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut panel = Self {
            hwnd,
            bar: ptr::null_mut(),
            ticket,
            cancel_message,
        };
        panel.bar = unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ticket as isize);
            SetWindowLongPtrW(hwnd, 0, cancel_message as isize);
            CreateWindowExW(
                0,
                PROGRESS_CLASSW,
                ptr::null(),
                WS_CHILD | WS_VISIBLE,
                scale(14),
                scale(13),
                w - scale(44),
                scale(15),
                hwnd,
                ptr::null_mut(),
                instance,
                ptr::null(),
            )
        };
        let cancel = unsafe {
            CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide(&t(language, "取消", "Cancel")).as_ptr(),
                WS_CHILD | WS_VISIBLE | BS_PUSHBUTTON as u32,
                w - scale(108),
                scale(40),
                scale(78),
                scale(24),
                hwnd,
                CANCEL_ID as _,
                instance,
                ptr::null(),
            )
        };
        if panel.bar.is_null() || cancel.is_null() {
            return Err(io::Error::last_os_error());
        }
        unsafe { ShowWindow(panel.hwnd, SW_SHOWNOACTIVATE) };
        Ok(panel)
    }

    pub(crate) fn refresh(
        panel: &mut Option<Self>,
        owner: HWND,
        instance: HINSTANCE,
        language: Language,
        inbox: &Inbox,
    ) {
        let Some((ticket, progress)) = inbox.consume() else {
            *panel = None;
            return;
        };
        let title = t(language, "正在接收剪贴板", "Receiving clipboard");
        Self::show(panel, owner, instance, language, ticket, &title, CANCEL);
        if let Some(panel) = panel {
            panel.position(progress.received as u64, progress.total as u64);
        }
    }

    pub(crate) fn show(
        panel: &mut Option<Self>,
        owner: HWND,
        instance: HINSTANCE,
        language: Language,
        ticket: usize,
        title: &str,
        cancel_message: u32,
    ) {
        if panel
            .as_ref()
            .is_none_or(|panel| panel.ticket != ticket || panel.cancel_message != cancel_message)
        {
            *panel = Self::new(owner, instance, language, ticket, title, cancel_message).ok();
        }
    }

    pub(crate) fn position(&self, received: u64, total: u64) {
        let position = received.saturating_mul(100) / total.max(1);
        unsafe { SendMessageW(self.bar, PBM_SETPOS, position.min(100) as usize, 0) };
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        unsafe { DestroyWindow(self.hwnd) };
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_CLOSE | WM_COMMAND if message == WM_CLOSE || wparam & 0xffff == CANCEL_ID => {
            let owner = GetWindow(hwnd, GW_OWNER);
            let ticket = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as usize;
            let cancel_message = GetWindowLongPtrW(hwnd, 0) as u32;
            PostMessageW(owner, cancel_message, ticket, 0);
            ShowWindow(hwnd, SW_HIDE);
            0
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}
