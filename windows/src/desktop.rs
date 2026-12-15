use crate::{dialog, startup, tray};
use mouse_keyboard_core::{Command, Language, Runtime};
use std::{io, ptr};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Shell::{ShellExecuteW, NIN_SELECT},
        WindowsAndMessaging::*,
    },
};

const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
pub const TRAY_MESSAGE: u32 = WM_APP + 1;
const SHOW_MENU: u32 = WM_APP + 2;
const REFRESH: u32 = WM_APP + 3;
const TASKBAR_READY: u32 = WM_APP + 4;
pub const SMOKE_TIMER: usize = 1;

pub fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

pub fn t(language: Language, zh: &str, en: &str) -> String {
    if language == Language::English {
        en
    } else {
        zh
    }
    .into()
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    if let Err(error) = event_loop() {
        report(ptr::null_mut(), &error.to_string());
        return Err(error);
    }
    Ok(())
}

fn event_loop() -> Result<(), Box<dyn std::error::Error>> {
    let smoke = std::env::args().any(|arg| arg == "--menu-smoke");
    let instance = unsafe { GetModuleHandleW(ptr::null()) };
    let class_name = wide("MouseKeyboardTrayWindow");
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        lpszClassName: class_name.as_ptr(),
        ..Default::default()
    };
    if unsafe { RegisterClassW(&class) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class_name.as_ptr(),
            wide("Mouse Keyboard").as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr::null(),
        )
    };
    if hwnd.is_null() {
        return Err(io::Error::last_os_error().into());
    }
    let _window = Window(hwnd);
    let mut icon = tray::Icon::new(hwnd, instance)?;
    if smoke {
        for _ in 0..20 {
            let menu = tray::build(&Default::default(), Ok(false), None)?;
            unsafe { SetTimer(hwnd, SMOKE_TIMER, 60, None) };
            if menu.track(hwnd, icon.anchor())?.is_some() {
                return Err(io::Error::other("Menu smoke expected dismissal").into());
            }
            unsafe { KillTimer(hwnd, SMOKE_TIMER) };
        }
        println!("20 native menu cycles OK");
        return Ok(());
    }
    let window_address = hwnd as usize;
    let runtime = Runtime::start_with_input(
        std::sync::Arc::new(mouse_keyboard_platform::NativeInput::new()),
        move || unsafe {
            PostMessageW(window_address as HWND, REFRESH, 0, 0);
        },
    )?;
    let mut problem = None;
    let mut message = MSG::default();
    loop {
        match unsafe { GetMessageW(&mut message, ptr::null_mut(), 0, 0) } {
            -1 => return Err(io::Error::last_os_error().into()),
            0 => break,
            _ => {}
        }
        match (message.hwnd, message.message) {
            (window, SHOW_MENU) if window == hwnd => {
                let point = POINT {
                    x: message.wParam as i32,
                    y: message.lParam as i32,
                };
                let _ = runtime.send(Command::CheckPorts);
                let snapshot = runtime.snapshot();
                let language = snapshot.language;
                let menu = tray::build(&snapshot, startup::enabled(), problem.as_deref())?;
                runtime.set_configuration_focused(true);
                let action = menu.track(hwnd, point)?;
                problem = match action {
                    Some(tray::Action::Quit) => break,
                    Some(tray::Action::Run(command)) => {
                        runtime.send(command).err().map(str::to_owned)
                    }
                    Some(tray::Action::Edit(edit)) => {
                        dialog::show(hwnd, instance, &runtime, &snapshot, edit)
                            .err()
                            .map(|error| error.to_string())
                    }
                    Some(tray::Action::Startup(enable)) => {
                        startup::set(enable).err().map(|error| error.to_string())
                    }
                    Some(tray::Action::Firewall) => {
                        shell(hwnd, language).err().map(|error| error.to_string())
                    }
                    None => problem,
                };
                runtime.set_configuration_focused(false);
                let _ = icon.refresh(&runtime.snapshot(), problem.is_some());
            }
            (window, REFRESH) if window == hwnd => {
                let _ = icon.refresh(&runtime.snapshot(), problem.is_some());
            }
            (window, TASKBAR_READY) if window == hwnd => {
                let _ = icon.register();
                let _ = icon.refresh(&runtime.snapshot(), problem.is_some());
            }
            _ => unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            },
        }
    }
    Ok(())
}

fn shell(hwnd: HWND, language: Language) -> io::Result<()> {
    let status = unsafe {
        ShellExecuteW(
            hwnd,
            wide("open").as_ptr(),
            wide("control.exe").as_ptr(),
            wide("/name Microsoft.WindowsFirewall").as_ptr(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    if status <= 32 {
        return Err(io::Error::other(t(
            language,
            "无法打开 Windows 防火墙",
            "Could not open Windows Firewall",
        )));
    }
    Ok(())
}

fn report(hwnd: HWND, message: &str) {
    unsafe {
        MessageBoxW(
            hwnd,
            wide(message).as_ptr(),
            wide("Mouse Keyboard").as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
}

struct Window(HWND);

impl Drop for Window {
    fn drop(&mut self) {
        unsafe { DestroyWindow(self.0) };
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        TRAY_MESSAGE
            if matches!(
                lp as u16 as u32,
                NIN_SELECT | NIN_KEYSELECT | WM_CONTEXTMENU
            ) =>
        {
            // Version 4 packs the keyboard or mouse activation anchor in wParam.
            let x = wp as i16 as i32;
            let y = (wp >> 16) as i16 as i32;
            PostMessageW(hwnd, SHOW_MENU, x as usize, y as isize);
            0
        }
        WM_MEASUREITEM if wp == 0 => tray::measure_error(hwnd, lp),
        WM_DRAWITEM if wp == 0 => tray::draw_error(lp),
        WM_TIMER if wp == SMOKE_TIMER => {
            KillTimer(hwnd, SMOKE_TIMER);
            EndMenu();
            0
        }
        WM_CLOSE => {
            PostQuitMessage(0);
            0
        }
        WM_APP..=0xbfff => DefWindowProcW(hwnd, msg, wp, lp),
        _ if msg >= 0xc000 && msg == RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) => {
            PostMessageW(hwnd, TASKBAR_READY, 0, 0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
