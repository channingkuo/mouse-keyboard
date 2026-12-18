//! Native tray menu, mirroring `macos/Sources/SharingMenu.swift` row for row.

use crate::{
    desktop::{t, wide},
    editor::Editor,
    error_preview, permissions,
};
use mouse_keyboard_core::{
    clipboard::{ClipboardFilesStatus, ClipboardStatus},
    input::{Alignment, Edge},
    Command, Language, Pairing, Role, SharingState, Snapshot,
};
use std::{io, mem::size_of, ptr, rc::Rc};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT, SIZE},
    Graphics::Gdi::*,
    UI::{
        Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_SELECTED, ODT_MENU},
        HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi, SystemParametersInfoForDpi},
        WindowsAndMessaging::*,
    },
};

pub enum Action {
    Run(Command),
    Edit(Editor),
    Startup(bool),
    Firewall,
    OpenRepository,
    CopyError(Rc<MenuText>),
    Quit,
}

pub struct Menu {
    root: Popup,
    actions: Vec<Action>,
    language: Language,
    port_row: Option<Rc<MenuText>>,
}

pub struct MenuText {
    pub message: String,
    copy_label: Option<Vec<u16>>,
}

struct Popup(HMENU);

impl Popup {
    fn new() -> io::Result<Self> {
        let menu = unsafe { CreatePopupMenu() };
        if menu.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(menu))
        }
    }
}

impl Drop for Popup {
    fn drop(&mut self) {
        unsafe { DestroyMenu(self.0) };
    }
}

fn add(parent: HMENU, flags: MENU_ITEM_FLAGS, id: usize, text: *const u16) -> io::Result<()> {
    if unsafe { AppendMenuW(parent, flags, id, text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

impl Menu {
    fn row(
        &mut self,
        parent: HMENU,
        title: &str,
        checked: bool,
        enabled: bool,
        action: Action,
    ) -> io::Result<()> {
        self.actions.push(action);
        let check = if checked { MF_CHECKED } else { MF_UNCHECKED };
        let disabled = if enabled { 0 } else { MF_GRAYED };
        add(
            parent,
            MF_STRING | check | disabled,
            self.actions.len(),
            wide(&title.replace('&', "&&")).as_ptr(),
        )
    }

    fn label(&mut self, parent: HMENU, title: &str) -> io::Result<()> {
        add(
            parent,
            MF_STRING | MF_GRAYED,
            0,
            wide(&title.replace('&', "&&")).as_ptr(),
        )
    }

    fn error(&mut self, parent: HMENU, message: &str) -> io::Result<()> {
        let row = Rc::new(MenuText {
            message: message.to_owned(),
            copy_label: Some(wide(&t(self.language, "复制", "Copy"))),
        });
        let title = t(self.language, "复制错误信息", "Copy error message");
        Self::text_row(parent, &row, &title, (self.actions.len() + 1) as u32)?;
        self.actions.push(Action::CopyError(row));
        Ok(())
    }

    fn port_summary(&mut self, parent: HMENU, message: String) -> io::Result<()> {
        let row = Rc::new(MenuText {
            message,
            copy_label: None,
        });
        Self::text_row(parent, &row, &row.message, 0)?;
        self.port_row = Some(row);
        Ok(())
    }

    fn text_row(parent: HMENU, row: &Rc<MenuText>, title: &str, id: u32) -> io::Result<()> {
        let mut title = wide(title);
        let item = MENUITEMINFOW {
            cbSize: size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_FTYPE | MIIM_STATE | MIIM_ID | MIIM_DATA | MIIM_STRING,
            fType: MFT_OWNERDRAW,
            fState: if id == 0 { MFS_DISABLED } else { MFS_ENABLED },
            wID: id,
            dwItemData: Rc::as_ptr(row) as usize,
            dwTypeData: title.as_mut_ptr(),
            ..Default::default()
        };
        if unsafe { InsertMenuItemW(parent, u32::MAX, 1, &item) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn separator(&mut self, parent: HMENU) -> io::Result<()> {
        add(parent, MF_SEPARATOR, 0, ptr::null())
    }

    fn submenu(&mut self, parent: HMENU, title: &str, enabled: bool) -> io::Result<HMENU> {
        let child = Popup::new()?;
        let flags = MF_POPUP | if enabled { 0 } else { MF_GRAYED };
        add(
            parent,
            flags,
            child.0 as usize,
            wide(&title.replace('&', "&&")).as_ptr(),
        )?;
        let raw = child.0;
        std::mem::forget(child); // DestroyMenu on the root recursively frees its children.
        Ok(raw)
    }

    /// A submenu of checked options, matching `SharingMenu.choice` on macOS.
    fn choice<T: Copy + PartialEq>(
        &mut self,
        parent: HMENU,
        title: &str,
        enabled: bool,
        current: T,
        options: Vec<(T, String, Command)>,
    ) -> io::Result<()> {
        let child = self.submenu(parent, title, enabled)?;
        for (value, text, command) in options {
            self.row(child, &text, value == current, true, Action::Run(command))?;
        }
        Ok(())
    }

    pub fn track(mut self, hwnd: HWND, point: POINT) -> io::Result<Option<Action>> {
        unsafe {
            SetForegroundWindow(hwnd);
            let id = TrackPopupMenuEx(
                self.root.0,
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                point.x,
                point.y,
                hwnd,
                ptr::null(),
            );
            PostMessageW(hwnd, WM_NULL, 0, 0);
            if id == 0 {
                return Ok(None);
            }
            let index = (id - 1) as usize;
            if index >= self.actions.len() {
                return Err(io::Error::other("Invalid tray menu command"));
            }
            Ok(Some(self.actions.swap_remove(index)))
        }
    }
}

pub fn summary(s: &Snapshot) -> String {
    let (zh, en) = if !s.ready {
        ("服务未就绪", "Service unavailable")
    } else {
        match &s.sharing_state {
            SharingState::Off => ("共享已关闭", "Sharing off"),
            SharingState::Starting => ("正在连接", "Connecting"),
            SharingState::AwaitingPeer => ("等待设备上线", "Waiting for peer"),
            SharingState::Listening => ("等待主控端", "Waiting for controller"),
            SharingState::Connected { paused: true, .. } => {
                ("已连接 · 输入暂停", "Connected · Input paused")
            }
            SharingState::Connected { .. } => ("已连接", "Connected"),
            SharingState::Failed(_) => ("共享失败", "Sharing failed"),
            SharingState::Emergency => ("快捷键已暂停共享", "Paused by shortcut"),
        }
    };
    t(s.language, zh, en)
}

pub fn ports(s: &Snapshot) -> [u16; 3] {
    let defaults = mouse_keyboard_core::Ports::default();
    if s.can_configure {
        [s.discovery_port, s.port, s.input_port]
    } else {
        [defaults.discovery, defaults.pairing, defaults.input]
    }
}

pub fn port_labels(l: Language) -> [String; 3] {
    [
        t(l, "发现", "Discovery"),
        t(l, "配对", "Pairing"),
        t(l, "输入", "Input"),
    ]
}

pub fn build(s: &Snapshot, startup: io::Result<bool>, problem: Option<&str>) -> io::Result<Menu> {
    let mut m = Menu {
        root: Popup::new()?,
        actions: Vec::new(),
        language: s.language,
        port_row: None,
    };
    populate(&mut m, s, startup, problem)?;
    Ok(m)
}

fn populate(
    m: &mut Menu,
    s: &Snapshot,
    startup: io::Result<bool>,
    problem: Option<&str>,
) -> io::Result<()> {
    let root = m.root.0;
    let tr = |zh: &str, en: &str| t(s.language, zh, en);
    m.label(
        root,
        if s.name.is_empty() {
            "Mouse Keyboard"
        } else {
            &s.name
        },
    )?;
    let detail = match &s.sharing_state {
        SharingState::Connected { peer, .. } => format!("{} · {peer}", summary(s)),
        _ => summary(s),
    };
    m.label(root, &detail)?;
    messages(m, s, root, problem)?;
    m.row(
        root,
        &tr("启用键鼠共享", "Enable sharing"),
        s.sharing_enabled,
        s.ready && s.role != Role::Unselected,
        Action::Run(Command::ToggleSharing),
    )?;
    m.row(
        root,
        &tr("共享剪贴板", "Share Clipboard"),
        s.clipboard_enabled,
        s.can_configure,
        Action::Run(Command::SetClipboardEnabled(!s.clipboard_enabled)),
    )?;
    m.row(
        root,
        &tr("共享剪贴板文件", "Share Clipboard Files"),
        s.clipboard_enabled && s.clipboard_files_enabled,
        s.can_configure && s.clipboard_enabled,
        Action::Run(Command::SetClipboardFilesEnabled(
            !s.clipboard_files_enabled,
        )),
    )?;
    if s.clipboard_enabled {
        let status = match s.clipboard_status {
            ClipboardStatus::Off | ClipboardStatus::Waiting => {
                tr("剪贴板 · 等待双方开启", "Clipboard · waiting for peer")
            }
            ClipboardStatus::Unsupported => {
                tr("剪贴板 · 对端版本不支持", "Clipboard · peer unsupported")
            }
            ClipboardStatus::Active => {
                tr("剪贴板 · 自动同步新复制", "Clipboard · syncing new copies")
            }
            ClipboardStatus::Failed => tr("剪贴板 · 同步失败", "Clipboard · sync failed"),
        };
        m.label(root, &status)?;
    }
    if s.clipboard_enabled && s.clipboard_files_enabled {
        let status = match s.clipboard_files_status {
            ClipboardFilesStatus::Off | ClipboardFilesStatus::Waiting => tr(
                "剪贴板文件 · 等待对端",
                "Clipboard files · waiting for peer",
            ),
            ClipboardFilesStatus::Unsupported => tr(
                "剪贴板文件 · 对端版本不支持",
                "Clipboard files · peer unsupported",
            ),
            ClipboardFilesStatus::Ready => tr("剪贴板文件 · 可共享", "Clipboard files · ready"),
            ClipboardFilesStatus::Paste => {
                tr("剪贴板文件 · 可以粘贴", "Clipboard files · ready to paste")
            }
            ClipboardFilesStatus::Reading => tr(
                "剪贴板文件 · 对端正在读取",
                "Clipboard files · peer is reading",
            ),
            ClipboardFilesStatus::Failed => tr(
                "剪贴板文件 · 读取或发布失败",
                "Clipboard files · read or publish failed",
            ),
        };
        m.label(root, &status)?;
    }
    m.choice(
        root,
        &tr("本机角色", "Role"),
        s.ready,
        s.role,
        vec![
            (
                Role::Server,
                tr("主控端", "Controller"),
                Command::SetRole(Role::Server),
            ),
            (
                Role::Client,
                tr("接收端", "Receiver"),
                Command::SetRole(Role::Client),
            ),
        ],
    )?;
    if !s.peers.is_empty() {
        let title = if s.role == Role::Client {
            tr("授权主控", "Controller")
        } else {
            tr("目标设备", "Target")
        };
        let selected = s
            .layout
            .target
            .or_else(|| (s.peers.len() == 1).then(|| s.peers[0].id));
        m.choice(
            root,
            &title,
            s.ready,
            selected,
            s.peers
                .iter()
                .map(|peer| {
                    (
                        Some(peer.id),
                        peer.name.clone(),
                        Command::SetTarget(peer.id),
                    )
                })
                .collect(),
        )?;
    }
    if s.role == Role::Server {
        let side = matches!(s.layout.edge, Edge::Left | Edge::Right);
        m.choice(
            root,
            &tr("共享边缘", "Screen edge"),
            s.ready,
            s.layout.edge,
            vec![
                (Edge::Left, tr("左侧", "Left"), Command::SetEdge(Edge::Left)),
                (
                    Edge::Right,
                    tr("右侧", "Right"),
                    Command::SetEdge(Edge::Right),
                ),
                (Edge::Top, tr("上方", "Top"), Command::SetEdge(Edge::Top)),
                (
                    Edge::Bottom,
                    tr("下方", "Bottom"),
                    Command::SetEdge(Edge::Bottom),
                ),
            ],
        )?;
        m.choice(
            root,
            &tr("屏幕对齐", "Screen alignment"),
            s.ready,
            s.layout.alignment,
            vec![
                (
                    Alignment::Proportional,
                    tr("按比例", "Proportional"),
                    Command::SetAlignment(Alignment::Proportional),
                ),
                (
                    Alignment::Start,
                    if side {
                        tr("上对齐", "Top")
                    } else {
                        tr("左对齐", "Left")
                    },
                    Command::SetAlignment(Alignment::Start),
                ),
                (
                    Alignment::End,
                    if side {
                        tr("下对齐", "Bottom")
                    } else {
                        tr("右对齐", "Right")
                    },
                    Command::SetAlignment(Alignment::End),
                ),
            ],
        )?;
        if s.sharing_enabled {
            m.label(
                root,
                &tr("紧急暂停  Ctrl+Alt+Esc", "Emergency pause  Ctrl+Alt+Esc"),
            )?;
        }
    }
    m.separator(root)?;
    connections(m, root, s)?;
    m.separator(root)?;
    preferences(m, root, s, startup)?;
    m.row(
        root,
        &format!(
            "{} {} · {}",
            tr("版本", "Version"),
            env!("CARGO_PKG_VERSION"),
            env!("CARGO_PKG_AUTHORS"),
        ),
        false,
        true,
        Action::OpenRepository,
    )?;
    m.separator(root)?;
    m.row(
        root,
        &tr("退出 Mouse Keyboard", "Quit Mouse Keyboard"),
        false,
        true,
        Action::Quit,
    )?;
    Ok(())
}

fn messages(m: &mut Menu, s: &Snapshot, root: HMENU, problem: Option<&str>) -> io::Result<()> {
    let labels = port_labels(s.language);
    let values = ports(s);
    for issue in &s.port_issues {
        let label = values
            .iter()
            .position(|&port| port == issue.port)
            .map_or("UDP".to_owned(), |index| labels[index].clone());
        m.error(
            root,
            &format!("{label} UDP {} · {}", issue.port, issue.reason),
        )?;
    }
    if let SharingState::Failed(error) = &s.sharing_state {
        m.error(root, error)?;
    }
    for error in s.error.as_deref().into_iter().chain(problem) {
        m.error(root, error)?;
    }
    Ok(())
}

fn connections(m: &mut Menu, root: HMENU, s: &Snapshot) -> io::Result<()> {
    let tr = |zh: &str, en: &str| t(s.language, zh, en);
    m.label(root, &tr("设备与配对", "Devices & Pairing"))?;
    for address in &s.addresses {
        m.label(root, &format!("{address}:{}", s.port))?;
    }
    if !s.ready {
        return Ok(());
    }
    if s.role == Role::Unselected {
        m.label(root, &tr("请先选择本机角色", "Select a role first"))?;
    } else {
        match &s.pairing {
            Pairing::Idle => {
                m.row(
                    root,
                    &tr("允许对方发起配对", "Allow pairing"),
                    false,
                    true,
                    Action::Run(Command::Arm),
                )?;
                m.row(
                    root,
                    &tr("刷新局域网设备", "Scan local network"),
                    false,
                    true,
                    Action::Run(Command::Scan),
                )?;
                let mut candidates = s
                    .candidates
                    .iter()
                    .filter(|peer| !s.peers.iter().any(|paired| paired.id == peer.id))
                    .peekable();
                let devices = m.submenu(
                    root,
                    &tr("局域网设备", "LAN Devices"),
                    candidates.peek().is_some(),
                )?;
                for peer in candidates {
                    m.row(
                        devices,
                        &format!("{} · {}", peer.name, peer.address),
                        false,
                        peer.role != s.role && peer.role != Role::Unselected,
                        Action::Run(Command::Pair(peer.address, Some(peer.id))),
                    )?;
                }
                m.row(
                    root,
                    &tr("按 IP 添加…", "Add by IP…"),
                    false,
                    true,
                    Action::Edit(Editor::Address),
                )?;
            }
            Pairing::Compare { token, name, code } => {
                m.label(root, &format!("{name} · {code}"))?;
                for (approve, title) in [
                    (true, tr("两端短码一致，确认配对", "Codes match · Approve")),
                    (false, tr("拒绝", "Reject")),
                ] {
                    m.row(
                        root,
                        &title,
                        false,
                        true,
                        Action::Run(Command::Decide {
                            token: *token,
                            approve,
                        }),
                    )?;
                }
            }
            phase => {
                let text = match phase {
                    Pairing::Listening => tr("等待配对请求…", "Waiting for request…"),
                    Pairing::Confirmed { .. } => tr("等待对方确认…", "Waiting for approval…"),
                    _ => tr("正在连接…", "Connecting…"),
                };
                m.label(root, &text)?;
                m.row(
                    root,
                    &tr("取消配对请求", "Cancel pairing"),
                    false,
                    true,
                    Action::Run(Command::Cancel),
                )?;
            }
        }
    }
    if !s.peers.is_empty() {
        let remove = m.submenu(root, &tr("取消配对", "Unpair"), true)?;
        for peer in &s.peers {
            let confirm = m.submenu(
                remove,
                &format!("{} · {:.6}", peer.name, peer.id.to_string()),
                true,
            )?;
            m.row(
                confirm,
                &tr("确认移除", "Confirm removal"),
                false,
                true,
                Action::Run(Command::Remove(peer.id)),
            )?;
        }
    }
    Ok(())
}

fn preferences(
    m: &mut Menu,
    root: HMENU,
    s: &Snapshot,
    startup: io::Result<bool>,
) -> io::Result<()> {
    let tr = |zh: &str, en: &str| t(s.language, zh, en);
    m.label(root, &tr("偏好设置", "Preferences"))?;
    let space = tr("", " ");
    let port_line = port_labels(s.language)
        .iter()
        .zip(ports(s))
        .map(|(label, number)| format!("{label}{space}{number}"))
        .collect::<Vec<_>>()
        .join(&tr(" ·", " · "));
    m.port_summary(root, port_line)?;
    m.row(
        root,
        &tr("修改默认端口…", "Change default ports…"),
        false,
        s.can_configure,
        Action::Edit(Editor::Ports),
    )?;
    m.row(
        root,
        &tr("更改设备名…", "Rename device…"),
        false,
        s.ready,
        Action::Edit(Editor::Name),
    )?;
    m.choice(
        root,
        &tr("语言", "Language"),
        s.ready,
        s.language,
        vec![
            (
                Language::Chinese,
                "简体中文".to_owned(),
                Command::SaveLanguage(Language::Chinese),
            ),
            (
                Language::English,
                "English".to_owned(),
                Command::SaveLanguage(Language::English),
            ),
        ],
    )?;
    let firewall = permissions::firewall_enabled();
    let status = |on: bool| {
        if on {
            tr("已开启", "On")
        } else {
            tr("已关闭", "Off")
        }
    };
    let permissions = m.submenu(
        root,
        &format!(
            "{} · {}",
            tr("系统权限", "System permissions"),
            status(firewall)
        ),
        true,
    )?;
    m.row(
        permissions,
        &format!(
            "{} · {}",
            tr("Windows 防火墙", "Windows Firewall"),
            status(firewall)
        ),
        firewall,
        true,
        Action::Firewall,
    )?;
    match startup {
        Ok(enabled) => m.row(
            root,
            &tr("登录时启动", "Open at login"),
            enabled,
            true,
            Action::Startup(!enabled),
        )?,
        Err(error) => m.error(
            root,
            &format!("{} · {error}", tr("登录时启动", "Open at login")),
        )?,
    }
    if let Some(screen) = &s.screen {
        let size = screen.logical_size();
        m.label(
            root,
            &format!(
                "{}  {} × {}",
                tr("主屏幕", "Main display"),
                size.width,
                size.height
            ),
        )?;
    }
    Ok(())
}

// A Windows logical pixel at 96 DPI occupies the same layout unit as an AppKit point.
const MENU_WIDTH: i32 = 280;

struct TextLayout {
    lines: Vec<Vec<u16>>,
    width: i32,
    line_height: i32,
    height: i32,
    inset: i32,
    gap: i32,
    button_width: i32,
    button_height: i32,
}

impl TextLayout {
    unsafe fn measure(dc: HDC, dpi: u32, row: &MenuText) -> Self {
        let scale = |value| (value * dpi as i32 + 48) / 96;
        let width = scale(MENU_WIDTH);
        let inset = scale(12);
        let line_height = text_extent(dc, &[b'M' as u16]).cy.max(1);
        let (button_width, button_height, gap) =
            row.copy_label.as_ref().map_or((0, 0, 0), |label| {
                (
                    text_extent(dc, &label[..label.len() - 1]).cx + scale(16),
                    line_height + scale(8),
                    scale(8),
                )
            });
        let dots_width = text_extent(dc, &[b'.' as u16; 3]).cx;
        let text_width = (width - 2 * inset - gap - button_width).max(1);
        let lines = error_preview::lines(&row.message, text_width, dots_width, |text, width| {
            let mut fit = 0;
            if !text.is_empty() && width > 0 {
                GetTextExtentExPointW(
                    dc,
                    text.as_ptr(),
                    text.len() as i32,
                    width,
                    &mut fit,
                    ptr::null_mut(),
                    &mut SIZE::default(),
                );
            }
            fit.max(0) as usize
        });
        let height = (line_height * lines.len() as i32).max(button_height) + scale(8);
        Self {
            lines,
            width,
            line_height,
            height,
            inset,
            gap,
            button_width,
            button_height,
        }
    }
}

unsafe fn text_extent(dc: HDC, text: &[u16]) -> SIZE {
    let mut size = SIZE::default();
    GetTextExtentPoint32W(dc, text.as_ptr(), text.len() as i32, &mut size);
    size
}

pub unsafe fn measure_text(hwnd: HWND, data: isize) -> isize {
    let item = &mut *(data as *mut MEASUREITEMSTRUCT);
    if item.CtlType != ODT_MENU || item.itemData == 0 {
        return 0;
    }
    let row = &*(item.itemData as *const MenuText);
    let dpi = window_dpi(hwnd);
    let dc = GetDC(hwnd);
    let font = menu_font(dpi, row.copy_label.is_none());
    let old = SelectObject(dc, font);
    let layout = TextLayout::measure(dc, dpi, row);
    item.itemWidth = layout.width as u32;
    item.itemHeight = layout.height.max(GetSystemMetricsForDpi(SM_CYMENU, dpi)) as u32;
    SelectObject(dc, old);
    DeleteObject(font);
    ReleaseDC(hwnd, dc);
    1
}

pub unsafe fn draw_text(hwnd: HWND, data: isize) -> isize {
    let item = &*(data as *const DRAWITEMSTRUCT);
    if item.CtlType != ODT_MENU || item.itemData == 0 {
        return 0;
    }
    let row = &*(item.itemData as *const MenuText);
    let dc = item.hDC;
    let dpi = window_dpi(hwnd);
    let font = menu_font(dpi, row.copy_label.is_none());
    let saved = SaveDC(dc);
    SelectObject(dc, font);
    let layout = TextLayout::measure(dc, dpi, row);
    let selected = item.itemState & ODS_SELECTED != 0;
    let background = if selected {
        COLOR_HIGHLIGHT
    } else {
        COLOR_MENU
    };
    FillRect(dc, &item.rcItem, GetSysColorBrush(background));
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(
        dc,
        if selected {
            GetSysColor(COLOR_HIGHLIGHTTEXT)
        } else if row.copy_label.is_some() {
            0x000000b0
        } else {
            GetSysColor(COLOR_GRAYTEXT)
        },
    );

    let right = item.rcItem.right - layout.inset;
    let center_y = (item.rcItem.top + item.rcItem.bottom) / 2;
    let mut button = RECT {
        left: right - layout.button_width,
        top: center_y - layout.button_height / 2,
        right,
        bottom: center_y - layout.button_height / 2 + layout.button_height,
    };
    let mut text = RECT {
        left: item.rcItem.left + layout.inset,
        top: center_y - layout.lines.len() as i32 * layout.line_height / 2,
        right: button.left - layout.gap,
        bottom: 0,
    };
    for line in &layout.lines {
        text.bottom = text.top + layout.line_height;
        DrawTextW(
            dc,
            line.as_ptr(),
            line.len() as i32,
            &mut text,
            DT_SINGLELINE | DT_NOPREFIX,
        );
        text.top = text.bottom;
    }

    if let Some(label) = &row.copy_label {
        DrawFrameControl(dc, &mut button, DFC_BUTTON, DFCS_BUTTONPUSH);
        SetTextColor(dc, GetSysColor(COLOR_BTNTEXT));
        DrawTextW(
            dc,
            label.as_ptr(),
            -1,
            &mut button,
            DT_SINGLELINE | DT_CENTER | DT_VCENTER | DT_NOPREFIX,
        );
    }
    RestoreDC(dc, saved);
    DeleteObject(font);
    1
}

unsafe fn window_dpi(hwnd: HWND) -> u32 {
    match GetDpiForWindow(hwnd) {
        0 => 96,
        dpi => dpi,
    }
}

unsafe fn menu_font(dpi: u32, small: bool) -> HFONT {
    let mut metrics = NONCLIENTMETRICSW {
        cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
        ..Default::default()
    };
    SystemParametersInfoForDpi(
        SPI_GETNONCLIENTMETRICS,
        metrics.cbSize,
        (&mut metrics as *mut NONCLIENTMETRICSW).cast(),
        0,
        dpi,
    );
    if small {
        metrics.lfMenuFont.lfHeight = metrics.lfMenuFont.lfHeight * 85 / 100;
    }
    CreateFontIndirectW(&metrics.lfMenuFont)
}
