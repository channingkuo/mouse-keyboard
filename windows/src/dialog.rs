use crate::{
    desktop::{t, wide},
    tray,
};
use mouse_keyboard_core::{Command, Ports, Runtime, Snapshot};
use std::{io, net::SocketAddrV4, ptr};
use windows_sys::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::*,
};

#[derive(Clone, Copy)]
pub enum Editor {
    Name,
    Address,
    Ports,
}

struct Dialog<'a> {
    editor: Editor,
    runtime: &'a Runtime,
    snapshot: &'a Snapshot,
}

pub fn show(
    owner: HWND,
    instance: HINSTANCE,
    runtime: &Runtime,
    snapshot: &Snapshot,
    editor: Editor,
) -> io::Result<()> {
    let dialog = Dialog {
        editor,
        runtime,
        snapshot,
    };
    let resource = if matches!(editor, Editor::Ports) {
        102
    } else {
        101
    };
    let result = unsafe {
        DialogBoxParamW(
            instance,
            ptr::without_provenance(resource),
            owner,
            Some(callback),
            ptr::addr_of!(dialog) as isize,
        )
    };
    if result == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

unsafe extern "system" fn callback(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> isize {
    if msg == WM_INITDIALOG {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, l);
        let dialog = &*(l as *const Dialog);
        let s = dialog.snapshot;
        let lang = s.language;
        let set = |id, value: &str| {
            SetDlgItemTextW(hwnd, id, wide(value).as_ptr());
        };
        set(IDOK, &t(lang, "确认", "OK"));
        set(IDCANCEL, &t(lang, "取消", "Cancel"));
        match dialog.editor {
            Editor::Name => {
                set(10, &t(lang, "设备名", "Name"));
                set(20, &s.name);
            }
            Editor::Address => set(10, "IPv4[:port]"),
            Editor::Ports => {
                for (i, (label, port)) in tray::port_labels(lang)
                    .into_iter()
                    .zip(tray::ports(s))
                    .enumerate()
                {
                    set(10 + i as i32, &label);
                    set(20 + i as i32, &port.to_string());
                }
            }
        }
        return 1;
    }
    if msg != WM_COMMAND {
        return 0;
    }
    match w as u16 as i32 {
        IDOK => {
            let dialog = &*(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Dialog);
            let read = |id| {
                let mut buf = [0; 256];
                let n = GetDlgItemTextW(hwnd, id, buf.as_mut_ptr(), buf.len() as i32);
                String::from_utf16_lossy(&buf[..n as usize])
                    .trim()
                    .to_owned()
            };
            let result = dialog
                .command([read(20), read(21), read(22)])
                .and_then(|cmd| dialog.runtime.send(cmd).map_err(str::to_owned));
            if let Err(error) = result {
                MessageBoxW(
                    hwnd,
                    wide(&error).as_ptr(),
                    wide("Mouse Keyboard").as_ptr(),
                    MB_ICONERROR,
                );
                return 1;
            }
        }
        IDCANCEL => {}
        _ => return 0,
    }
    EndDialog(hwnd, 1);
    1
}

impl Dialog<'_> {
    fn command(&self, [first, second, third]: [String; 3]) -> Result<Command, String> {
        let lang = self.snapshot.language;
        match self.editor {
            Editor::Name => Ok(Command::Rename(first)),
            Editor::Address => {
                let addr = first
                    .parse::<SocketAddrV4>()
                    .or_else(|_| {
                        first
                            .parse()
                            .map(|ip| SocketAddrV4::new(ip, self.snapshot.port))
                    })
                    .map_err(|_| {
                        t(
                            lang,
                            "请输入 IPv4 地址和可选端口",
                            "Enter IPv4 and optional port",
                        )
                    })?;
                Ok(Command::Pair(addr, None))
            }
            Editor::Ports => {
                let ports = Ports {
                    discovery: first.parse().unwrap_or_default(),
                    pairing: second.parse().unwrap_or_default(),
                    input: third.parse().unwrap_or_default(),
                };
                if !ports.valid() {
                    return Err(t(
                        lang,
                        "请输入三个不同的端口号（1024–65535）",
                        "Use three distinct ports from 1024 to 65535",
                    ));
                }
                Ok(Command::SavePorts(ports))
            }
        }
    }
}
