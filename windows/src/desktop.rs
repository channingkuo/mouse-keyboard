//! Tray event loop: owns the notification icon, the menu window and command dispatch.

use crate::{clipboard_progress, editor, icon, menu, permissions, startup, update};
use mouse_keyboard_core::{Command, Language, Runtime};
use std::{io, ptr, sync::Arc};
use windows_sys::Win32::{
    Foundation::{GlobalFree, HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::{
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        LibraryLoader::GetModuleHandleW,
        Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
        Ole::CF_UNICODETEXT,
    },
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
    let mut tray = icon::Icon::new(hwnd)?;
    if smoke {
        for _ in 0..20 {
            let diagnostic = "Unable to connect to the target device. ".repeat(20);
            let menu = menu::build(&Default::default(), Ok(false), Some(&diagnostic))?;
            unsafe { SetTimer(hwnd, SMOKE_TIMER, 60, None) };
            if menu.track(hwnd, tray.anchor())?.is_some() {
                return Err(io::Error::other("Menu smoke expected dismissal").into());
            }
            unsafe { KillTimer(hwnd, SMOKE_TIMER) };
        }
        println!("20 native menu cycles ok");
        return Ok(());
    }
    let window_address = hwnd as usize;
    clipboard_progress::Panel::register(instance)?;
    let progress = Arc::new(clipboard_progress::Inbox::new(window_address));
    let clipboard = Arc::new(mouse_keyboard_platform::NativeClipboard::new(
        window_address,
        {
            let progress = progress.clone();
            move |value| progress.publish(value)
        },
    )?);
    let runtime = Runtime::start_with_clipboard(
        Arc::new(mouse_keyboard_platform::NativeInput::new()),
        clipboard,
        move || unsafe {
            PostMessageW(window_address as HWND, REFRESH, 0, 0);
        },
    )?;
    let mut reported_ready = false;
    let mut update_check: Option<update::Check> = None;
    let mut update_panel = None;
    let mut problem = None;
    let mut progress_panel = None;
    let mut message = MSG::default();
    'tray: loop {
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
                let menu = menu::build(&snapshot, startup::enabled(), problem.as_deref())?;
                runtime.set_configuration_focused(true);
                let action = menu.track(hwnd, point)?;
                problem = match action {
                    Some(menu::Action::Quit) => break,
                    Some(menu::Action::Run(command)) => {
                        runtime.send(command).err().map(str::to_owned)
                    }
                    Some(menu::Action::Edit(edit)) => {
                        editor::show(hwnd, instance, &runtime, &snapshot, edit)
                            .err()
                            .map(|error| error.to_string())
                    }
                    Some(menu::Action::Startup(enable)) => {
                        startup::set(enable).err().map(|error| error.to_string())
                    }
                    Some(menu::Action::Firewall) => permissions::open(hwnd, language)
                        .err()
                        .map(|error| error.to_string()),
                    Some(menu::Action::CheckUpdate) => {
                        if update_check.is_none() {
                            update_check = Some(update::Check::start(hwnd));
                        }
                        clipboard_progress::Panel::show(
                            &mut update_panel,
                            hwnd,
                            instance,
                            language,
                            0,
                            &t(language, "正在检查更新", "Checking for updates"),
                            update::CANCEL,
                        );
                        problem
                    }
                    Some(menu::Action::OpenRepository) => {
                        let status = unsafe {
                            ShellExecuteW(
                                hwnd,
                                wide("open").as_ptr(),
                                wide(env!("CARGO_PKG_REPOSITORY")).as_ptr(),
                                ptr::null(),
                                ptr::null(),
                                SW_SHOWNORMAL,
                            )
                        } as isize;
                        if status <= 32 {
                            Some(t(
                                language,
                                "无法打开 GitHub 仓库",
                                "Could not open the GitHub repository",
                            ))
                        } else {
                            problem
                        }
                    }
                    Some(menu::Action::CopyError(row)) => {
                        if let Err(error) = copy_error(hwnd, &row.message) {
                            report(
                                hwnd,
                                &format!(
                                    "{}: {error}",
                                    t(language, "无法复制错误信息", "Could not copy error message")
                                ),
                            );
                        }
                        problem
                    }
                    None => problem,
                };
                runtime.set_configuration_focused(false);
                clipboard_progress::Panel::refresh(
                    &mut progress_panel,
                    hwnd,
                    instance,
                    runtime.snapshot().language,
                    &progress,
                );
                let _ = tray.refresh(&runtime.snapshot(), problem.is_some());
            }
            (window, update::CANCEL) if window == hwnd => {
                if let Some(check) = &update_check {
                    check
                        .cancel
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                }
                update_panel = None;
            }
            (window, update::EVENT) if window == hwnd => {
                let language = runtime.snapshot().language;
                if let Some(check) = &mut update_check {
                    use update::Notice;
                    while let Ok(notice) = check.notices.try_recv() {
                        let cancelled = check.cancel.load(std::sync::atomic::Ordering::Relaxed);
                        match notice {
                            Notice::Notes(tag, notes) => {
                                check.summary = Some((tag, notes));
                                continue;
                            }
                            Notice::Progress(received, total) => {
                                if let Some(panel) = &update_panel {
                                    panel.position(received, total);
                                }
                                continue;
                            }
                            Notice::Ready(download) if !cancelled => {
                                drop(update_panel.take());
                                match update::confirm(
                                    hwnd,
                                    language,
                                    check.summary.as_ref(),
                                    download,
                                ) {
                                    Ok(true) => break 'tray,
                                    Ok(false) => {}
                                    Err(error) => {
                                        update::message(hwnd, language, &error.to_string(), true)
                                    }
                                }
                            }
                            Notice::Current if !cancelled => {
                                drop(update_panel.take());
                                update::message(
                                    hwnd,
                                    language,
                                    &t(language, "已是最新版本", "You're up to date"),
                                    false,
                                );
                            }
                            Notice::Error(error) if !cancelled => {
                                drop(update_panel.take());
                                update::message(
                                    hwnd,
                                    language,
                                    &format!(
                                        "{}\n{error}",
                                        t(
                                            language,
                                            "更新失败。可从菜单重试。",
                                            "Update failed. Retry from the tray menu."
                                        )
                                    ),
                                    true,
                                );
                            }
                            _ => {}
                        }
                        update_panel = None;
                        update_check = None;
                        break;
                    }
                }
            }
            (window, clipboard_progress::UPDATE) if window == hwnd => {
                clipboard_progress::Panel::refresh(
                    &mut progress_panel,
                    hwnd,
                    instance,
                    runtime.snapshot().language,
                    &progress,
                );
            }
            (window, clipboard_progress::CANCEL) if window == hwnd => {
                progress.cancel(message.wParam);
                clipboard_progress::Panel::refresh(
                    &mut progress_panel,
                    hwnd,
                    instance,
                    runtime.snapshot().language,
                    &progress,
                );
            }
            (window, REFRESH) if window == hwnd => {
                let snapshot = runtime.snapshot();
                if snapshot.ready && !reported_ready {
                    reported_ready = true;
                    update::ready();
                }
                let _ = tray.refresh(&snapshot, problem.is_some());
            }
            (window, TASKBAR_READY) if window == hwnd => {
                let _ = tray.register();
                let _ = tray.refresh(&runtime.snapshot(), problem.is_some());
            }
            _ => unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            },
        }
        if message.message == WM_SETTINGCHANGE {
            let _ = tray.reload_theme();
            let _ = tray.refresh(&runtime.snapshot(), problem.is_some());
        }
    }
    Ok(())
}

fn copy_error(hwnd: HWND, message: &str) -> io::Result<()> {
    let text = wide(message);
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of_val(text.as_slice()));
        if memory.is_null() {
            return Err(io::Error::last_os_error());
        }
        let result = (|| {
            let target = GlobalLock(memory).cast::<u16>();
            if target.is_null() {
                return Err(io::Error::last_os_error());
            }
            ptr::copy_nonoverlapping(text.as_ptr(), target, text.len());
            GlobalUnlock(memory);
            if OpenClipboard(hwnd) == 0 {
                return Err(io::Error::last_os_error());
            }
            let copied =
                EmptyClipboard() != 0 && !SetClipboardData(CF_UNICODETEXT.into(), memory).is_null();
            let result = if copied {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            };
            CloseClipboard();
            result
        })();
        if result.is_err() {
            GlobalFree(memory);
        }
        result
    }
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
        WM_MEASUREITEM if wp == 0 => menu::measure_text(hwnd, lp),
        WM_DRAWITEM if wp == 0 => menu::draw_text(hwnd, lp),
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
