//! Modal editors for the device name, the pairing address and the port triple.
//!
//! The macOS panel builds an `NSAlert` at run time: a label column, the fields, an
//! optional hint, and an inline red error that keeps the sheet open until the input is
//! accepted. This module builds the equivalent dialog template in memory so the Windows
//! editor behaves the same way instead of closing on the first validation failure.

use crate::{
    desktop::{t, wide},
    menu,
};
use mouse_keyboard_core::{Command, Ports, Runtime, Snapshot};
use std::{io, net::SocketAddrV4, ptr};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, RECT, WPARAM},
    UI::{Input::KeyboardAndMouse::SetFocus, WindowsAndMessaging::*},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Editor {
    Name,
    Address,
    Ports,
}

// Dialog template flags and control styles. windows-sys has no constants for the ones
// that live only in `winuser.h` as plain numbers.
const DS_MODALFRAME: u32 = 0x0080;
const DS_SETFONT: u32 = 0x0040;
const WS_VISIBLE_CHILD: u32 = WS_CHILD | WS_VISIBLE;
const SS_RIGHT: u32 = 0x0000_0002;
const SS_NOPREFIX: u32 = 0x0000_0080;
const SS_RIGHT_NOPREFIX: u32 = SS_RIGHT | SS_NOPREFIX;
const SS_LEFT_NOPREFIX: u32 = SS_NOPREFIX;
const ES_AUTOHSCROLL: u32 = 0x0080;
const EDIT_STYLE: u32 = WS_VISIBLE_CHILD | WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL;

const CLASS_BUTTON: u16 = 0x0080;
const CLASS_EDIT: u16 = 0x0081;
const CLASS_STATIC: u16 = 0x0082;

const ID_OK: u16 = 1;
const ID_CANCEL: u16 = 2;
const ID_ERROR: u16 = 30;
const ID_INFO: u16 = 31;
const FIELD_BASE: u16 = 20;

/// Control identifiers are `u16` inside a template and `i32` in the WIN32 calls.
fn control(value: u16) -> i32 {
    i32::from(value)
}

struct Template(Vec<u16>);

impl Template {
    fn word(&mut self, value: u16) {
        self.0.push(value);
    }

    fn dword(&mut self, value: u32) {
        self.word(value as u16);
        self.word((value >> 16) as u16);
    }

    fn text(&mut self, value: &str) {
        self.0.extend(value.encode_utf16());
        self.word(0);
    }

    /// Item templates must start on a `DWORD` boundary.
    fn align(&mut self) {
        if !self.0.len().is_multiple_of(2) {
            self.word(0);
        }
    }

    fn item(&mut self, item: &Item) {
        self.align();
        self.dword(item.style);
        self.dword(0);
        let rect = item.rect;
        for value in [rect.0, rect.1, rect.2, rect.3, item.id] {
            self.word(value);
        }
        self.word(0xFFFF);
        self.word(item.class);
        self.text(&item.text);
        self.word(0); // no creation data
    }
}

/// One control in the dialog template.
struct Item {
    style: u32,
    rect: (u16, u16, u16, u16),
    id: u16,
    class: u16,
    text: String,
}

struct EditorState<'a> {
    editor: Editor,
    runtime: &'a Runtime,
    snapshot: &'a Snapshot,
}

fn template(state: &EditorState, size: (u16, u16)) -> Template {
    let language = state.snapshot.language;
    let ports = state.editor == Editor::Ports;
    let mut items: Vec<Item> = Vec::new();
    let labels = match state.editor {
        Editor::Name => vec![t(language, "设备名", "Name")],
        Editor::Address => vec!["IPv4[:port]".to_owned()],
        Editor::Ports => menu::port_labels(language).to_vec(),
    };
    for (index, label) in labels.iter().enumerate() {
        let top = 14 + 24 * index as u16;
        items.push(Item {
            style: WS_VISIBLE_CHILD | SS_RIGHT_NOPREFIX,
            rect: (8, top, 72, 10),
            id: 10 + index as u16,
            class: CLASS_STATIC,
            text: label.clone(),
        });
        items.push(Item {
            style: EDIT_STYLE,
            rect: (86, top - 2, 156, 14),
            id: FIELD_BASE + index as u16,
            class: CLASS_EDIT,
            text: String::new(),
        });
    }
    let (error_top, button_top) = if ports {
        items.push(Item {
            style: WS_VISIBLE_CHILD | SS_LEFT_NOPREFIX,
            rect: (8, 84, 234, 20),
            id: ID_INFO,
            class: CLASS_STATIC,
            text: t(
                language,
                "两端发现端口须一致。更改端口会停止共享和当前配对请求。",
                "Use the same discovery port on both devices. Changes stop sharing and pending pairing.",
            ),
        });
        (110, 136)
    } else {
        (40, 68)
    };
    items.push(Item {
        style: WS_VISIBLE_CHILD | SS_LEFT_NOPREFIX,
        rect: (8, error_top, 234, 18),
        id: ID_ERROR,
        class: CLASS_STATIC,
        text: String::new(),
    });
    items.push(Item {
        style: WS_VISIBLE_CHILD | WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
        rect: (140, button_top, 50, 16),
        id: ID_OK,
        class: CLASS_BUTTON,
        text: t(language, "确认", "OK"),
    });
    items.push(Item {
        style: WS_VISIBLE_CHILD | WS_TABSTOP,
        rect: (198, button_top, 46, 16),
        id: ID_CANCEL,
        class: CLASS_BUTTON,
        text: t(language, "取消", "Cancel"),
    });

    dialog_template(&caption(state), size, &items)
}

fn dialog_template(title: &str, size: (u16, u16), items: &[Item]) -> Template {
    let mut template = Template(Vec::new());
    template.dword(WS_POPUP | WS_CAPTION | WS_SYSMENU | DS_MODALFRAME | DS_SETFONT | WS_VISIBLE);
    template.dword(0);
    template.word(items.len() as u16);
    for value in [0, 0, size.0, size.1, 0, 0] {
        template.word(value);
    }
    template.text(title);
    template.word(9); // point size, matching the shell UI font
    template.text("Segoe UI");
    for item in items {
        template.item(item);
    }
    template
}

pub fn confirm_update(
    owner: HWND,
    language: mouse_keyboard_core::Language,
    tag: &str,
    notes: &str,
) -> io::Result<bool> {
    let template = dialog_template(
        &format!("{} {tag}", t(language, "已校验更新", "Verified update")),
        (290, 162),
        &[
            Item {
                style: WS_VISIBLE_CHILD | SS_LEFT_NOPREFIX,
                rect: (8, 8, 274, 14),
                id: ID_INFO,
                class: CLASS_STATIC,
                text: t(
                    language,
                    "安装前会结束当前共享会话。",
                    "Installing will end the current sharing session.",
                ),
            },
            Item {
                style: WS_VISIBLE_CHILD
                    | WS_TABSTOP
                    | WS_BORDER
                    | WS_VSCROLL
                    | ES_MULTILINE as u32
                    | ES_READONLY as u32,
                rect: (8, 26, 274, 104),
                id: FIELD_BASE,
                class: CLASS_EDIT,
                text: notes.to_owned(),
            },
            Item {
                style: WS_VISIBLE_CHILD | WS_TABSTOP,
                rect: (115, 138, 83, 16),
                id: ID_OK,
                class: CLASS_BUTTON,
                text: t(language, "退出并安装", "Quit and Install"),
            },
            Item {
                style: WS_VISIBLE_CHILD | WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
                rect: (209, 138, 73, 16),
                id: ID_CANCEL,
                class: CLASS_BUTTON,
                text: t(language, "稍后", "Later"),
            },
        ],
    );
    let result = unsafe {
        DialogBoxIndirectParamW(
            windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(ptr::null()),
            template.0.as_ptr().cast(),
            owner,
            Some(confirm_update_callback),
            0,
        )
    };
    if result == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(result == 1)
}

unsafe extern "system" fn confirm_update_callback(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    _: LPARAM,
) -> isize {
    match msg {
        WM_INITDIALOG => {
            center(hwnd);
            SetFocus(GetDlgItem(hwnd, control(ID_CANCEL)));
        }
        WM_COMMAND if w as u16 == ID_OK => {
            EndDialog(hwnd, 1);
            return 1;
        }
        WM_CLOSE | WM_COMMAND if msg == WM_CLOSE || w as u16 == ID_CANCEL => {
            EndDialog(hwnd, 0);
            return 1;
        }
        _ => {}
    }
    0
}

fn caption(state: &EditorState) -> String {
    let language = state.snapshot.language;
    match state.editor {
        Editor::Name => t(language, "更改设备名…", "Rename device…"),
        Editor::Address => t(language, "按 IP 添加…", "Add by IP…"),
        Editor::Ports => t(language, "修改默认端口…", "Change default ports…"),
    }
}

fn initial_values(state: &EditorState) -> Vec<String> {
    match state.editor {
        Editor::Name => vec![state.snapshot.name.clone()],
        Editor::Address => vec![String::new()],
        Editor::Ports => menu::ports(state.snapshot)
            .iter()
            .map(u16::to_string)
            .collect(),
    }
}

/// Returns `Ok(true)` when the editor was accepted, `Ok(false)` when it was cancelled.
pub fn show(
    owner: HWND,
    instance: windows_sys::Win32::Foundation::HINSTANCE,
    runtime: &Runtime,
    snapshot: &Snapshot,
    editor: Editor,
) -> io::Result<bool> {
    let state = EditorState {
        editor,
        runtime,
        snapshot,
    };
    let size = if editor == Editor::Ports {
        (250, 162)
    } else {
        (250, 94)
    };
    let template = template(&state, size);
    let result = unsafe {
        DialogBoxIndirectParamW(
            instance,
            template.0.as_ptr().cast(),
            owner,
            Some(callback),
            ptr::addr_of!(state) as isize,
        )
    };
    if result == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(result == 1)
}

unsafe extern "system" fn callback(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> isize {
    match msg {
        WM_INITDIALOG => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, l);
            let state = &*(l as *const EditorState);
            for (index, value) in initial_values(state).iter().enumerate() {
                SetDlgItemTextW(
                    hwnd,
                    control(FIELD_BASE + index as u16),
                    wide(value).as_ptr(),
                );
            }
            center(hwnd);
            SetFocus(GetDlgItem(hwnd, control(FIELD_BASE)) as HWND);
            1
        }
        WM_COMMAND => {
            let state = &*(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const EditorState);
            match w as u16 as i32 {
                command if command == i32::from(ID_OK) => {
                    if let Err((message, field)) = submit(hwnd, state) {
                        SetDlgItemTextW(hwnd, control(ID_ERROR), wide(&message).as_ptr());
                        SetFocus(GetDlgItem(hwnd, control(field)) as HWND);
                    } else {
                        EndDialog(hwnd, 1);
                    }
                }
                command if command == i32::from(ID_CANCEL) => {
                    EndDialog(hwnd, 0);
                }
                _ => return 0,
            }
            1
        }
        WM_CLOSE => {
            EndDialog(hwnd, 0);
            1
        }
        _ => 0,
    }
}

fn center(hwnd: HWND) {
    unsafe {
        let owner = GetWindow(hwnd, GW_OWNER);
        let mut dialog = RECT::default();
        let mut parent = RECT::default();
        if GetWindowRect(hwnd, &mut dialog) == 0 || GetWindowRect(owner, &mut parent) == 0 {
            return;
        }
        let x = parent.left + ((parent.right - parent.left) - (dialog.right - dialog.left)) / 2;
        let y = parent.top + ((parent.bottom - parent.top) - (dialog.bottom - dialog.top)) / 2;
        SetWindowPos(hwnd, ptr::null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
    }
}

fn submit(hwnd: HWND, state: &EditorState) -> Result<(), (String, u16)> {
    let language = state.snapshot.language;
    let field = |index: u16| {
        let mut buffer = [0_u16; 256];
        let length = unsafe {
            GetDlgItemTextW(
                hwnd,
                control(FIELD_BASE + index),
                buffer.as_mut_ptr(),
                buffer.len() as i32,
            )
        };
        String::from_utf16_lossy(&buffer[..length as usize])
            .trim()
            .to_owned()
    };
    let (command, focus) = match state.editor {
        Editor::Name => {
            let name = field(0);
            if name.chars().count() > 32 {
                return Err((
                    t(language, "名称须为 1–32 个字符", "Use 1–32 characters"),
                    FIELD_BASE,
                ));
            }
            (Command::Rename(name), FIELD_BASE)
        }
        Editor::Address => {
            let text = field(0);
            let address = text
                .parse::<SocketAddrV4>()
                .or_else(|_| {
                    text.parse()
                        .map(|ip| SocketAddrV4::new(ip, state.snapshot.port))
                })
                .map_err(|_| {
                    (
                        t(
                            language,
                            "请输入本地 IPv4 地址和可选端口",
                            "Enter a LAN IPv4 address and optional port",
                        ),
                        FIELD_BASE,
                    )
                })?;
            (Command::Pair(address, None), FIELD_BASE)
        }
        Editor::Ports => {
            let fields = [field(0), field(1), field(2)];
            let numbers: Vec<u16> = fields
                .iter()
                .filter_map(|text| {
                    text.chars()
                        .all(|c| c.is_ascii_digit())
                        .then(|| text.parse::<u16>().ok())
                        .flatten()
                        .filter(|port| *port >= 1024)
                })
                .collect();
            if numbers.len() != 3 || {
                let mut unique = numbers.clone();
                unique.sort_unstable();
                unique.dedup();
                unique.len() != 3
            } {
                return Err((
                    t(
                        language,
                        "请输入三个不同的端口号（1024–65535）",
                        "Use three distinct ports from 1024 to 65535",
                    ),
                    FIELD_BASE,
                ));
            }
            (
                Command::SavePorts(Ports {
                    discovery: numbers[0],
                    pairing: numbers[1],
                    input: numbers[2],
                }),
                FIELD_BASE,
            )
        }
    };
    state
        .runtime
        .send(command)
        .map_err(|error| (error.to_owned(), focus))
}
