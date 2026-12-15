//! Native tray menu, mirroring `macos/Sources/SharingMenu.swift` row for row.

use crate::{
    desktop::{t, wide},
    editor::Editor,
    permissions,
};
use mouse_keyboard_core::{
    input::{Alignment, Edge},
    Command, Language, Pairing, Role, SharingState, Snapshot,
};
use std::{io, mem::size_of, ptr};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::*,
    UI::{
        Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODT_MENU},
        WindowsAndMessaging::*,
    },
};

pub enum Action {
    Run(Command),
    Edit(Editor),
    Startup(bool),
    Firewall,
    Quit,
}

pub struct Menu {
    root: Popup,
    actions: Vec<Action>,
    errors: Vec<Vec<u16>>,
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

    /// Owner-drawn so a long diagnostic can wrap and stay readable.
    fn error(&mut self, parent: HMENU, message: &str) -> io::Result<()> {
        self.errors.push(wide(message));
        let text = self.errors.last().unwrap().as_ptr();
        add(parent, MF_OWNERDRAW | MF_GRAYED, 0, text)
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
        errors: Vec::new(),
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
                for peer in &s.candidates {
                    if !s.peers.iter().any(|paired| paired.id == peer.id) {
                        m.row(
                            root,
                            &format!("{} · {}", peer.name, peer.address),
                            false,
                            peer.role != s.role && peer.role != Role::Unselected,
                            Action::Run(Command::Pair(peer.address, Some(peer.id))),
                        )?;
                    }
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
    let port_line = port_labels(s.language)
        .iter()
        .zip(ports(s))
        .map(|(label, number)| format!("{label} {number}"))
        .collect::<Vec<_>>()
        .join(" · ");
    m.label(root, &port_line)?;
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

pub unsafe fn measure_error(hwnd: HWND, data: isize) -> isize {
    let item = &mut *(data as *mut MEASUREITEMSTRUCT);
    if item.CtlType != ODT_MENU || item.itemData == 0 {
        return 0;
    }
    let dc = GetDC(hwnd);
    let font = menu_font();
    let old = SelectObject(dc, font);
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 420,
        bottom: 0,
    };
    DrawTextW(
        dc,
        item.itemData as *const u16,
        -1,
        &mut rect,
        DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX,
    );
    item.itemWidth = (rect.right + 12) as u32;
    item.itemHeight = (rect.bottom + 6).max(GetSystemMetrics(SM_CYMENU)) as u32;
    SelectObject(dc, old);
    DeleteObject(font);
    ReleaseDC(hwnd, dc);
    1
}

pub unsafe fn draw_error(data: isize) -> isize {
    let item = &*(data as *const DRAWITEMSTRUCT);
    if item.CtlType != ODT_MENU || item.itemData == 0 {
        return 0;
    }
    let ctx = item.hDC;
    let font = menu_font();
    let saved = SaveDC(ctx);
    SelectObject(ctx, font);
    FillRect(ctx, &item.rcItem, GetSysColorBrush(COLOR_MENU));
    SetBkMode(ctx, TRANSPARENT as i32);
    SetTextColor(ctx, 0x000000b0);
    let gutter = GetSystemMetrics(SM_CXMENUCHECK) + 4;
    let mut rect = RECT {
        left: item.rcItem.left + gutter,
        top: item.rcItem.top + 3,
        ..item.rcItem
    };
    DrawTextW(
        ctx,
        item.itemData as *const u16,
        -1,
        &mut rect,
        DT_WORDBREAK | DT_NOPREFIX,
    );
    RestoreDC(ctx, saved);
    DeleteObject(font);
    1
}

unsafe fn menu_font() -> HFONT {
    let mut metrics = NONCLIENTMETRICSW {
        cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
        ..Default::default()
    };
    SystemParametersInfoW(
        SPI_GETNONCLIENTMETRICS,
        metrics.cbSize,
        (&mut metrics as *mut NONCLIENTMETRICSW).cast(),
        0,
    );
    CreateFontIndirectW(&metrics.lfMenuFont)
}
