use crate::{
    desktop::{t, wide, TRAY_MESSAGE},
    dialog::Editor,
};
use mouse_keyboard_core::{
    input::{Alignment, Edge},
    Command, Language, Pairing, Role, SharingState, Snapshot,
};
use std::{io, mem::size_of, ptr};
use windows_sys::Win32::{
    Foundation::{HINSTANCE, HWND, POINT, RECT},
    Graphics::Gdi::*,
    UI::{
        Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODT_MENU},
        Shell::*,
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

pub struct Icon {
    data: NOTIFYICONDATAW,
    normal: HICON,
    enabled: HICON,
    attention: HICON,
}

impl Icon {
    pub fn new(hwnd: HWND, instance: HINSTANCE) -> io::Result<Self> {
        let normal = unsafe {
            LoadImageW(
                instance,
                ptr::without_provenance(1),
                IMAGE_ICON,
                0,
                0,
                LR_DEFAULTSIZE | LR_SHARED,
            )
        };
        if normal.is_null() {
            return Err(io::Error::last_os_error());
        }
        let enabled = unsafe { LoadIconW(ptr::null_mut(), IDI_INFORMATION) };
        let attention = unsafe { LoadIconW(ptr::null_mut(), IDI_WARNING) };
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: TRAY_MESSAGE,
            hIcon: normal,
            ..Default::default()
        };
        for (dest, unit) in data.szTip.iter_mut().zip("Mouse Keyboard".encode_utf16()) {
            *dest = unit;
        }
        let mut icon = Self {
            data,
            normal,
            enabled,
            attention,
        };
        icon.register()?;
        Ok(icon)
    }

    pub fn register(&mut self) -> io::Result<()> {
        if unsafe { Shell_NotifyIconW(NIM_ADD, &self.data) } == 0 {
            return Err(io::Error::last_os_error());
        }
        self.data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        if unsafe { Shell_NotifyIconW(NIM_SETVERSION, &self.data) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn anchor(&self) -> POINT {
        let mut rect = RECT::default();
        let identity = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.data.hWnd,
            uID: self.data.uID,
            ..Default::default()
        };
        if unsafe { Shell_NotifyIconGetRect(&identity, &mut rect) } >= 0 {
            return POINT {
                x: rect.left,
                y: rect.top,
            };
        }
        let mut point = POINT::default();
        unsafe { GetCursorPos(&mut point) };
        point
    }

    pub fn refresh(&mut self, snapshot: &Snapshot, problem: bool) -> io::Result<()> {
        let attention = problem
            || snapshot.error.is_some()
            || !snapshot.port_issues.is_empty()
            || matches!(snapshot.pairing, Pairing::Compare { .. })
            || matches!(snapshot.sharing_state, SharingState::Failed(_));
        let symbol = if attention {
            self.attention
        } else if snapshot.sharing_enabled {
            self.enabled
        } else {
            self.normal
        };
        let mut tip = [0; 128];
        for (dest, unit) in tip[..127]
            .iter_mut()
            .zip(format!("Mouse Keyboard · {}", summary(snapshot)).encode_utf16())
        {
            *dest = unit;
        }
        if self.data.hIcon != symbol || self.data.szTip != tip {
            self.data.hIcon = symbol;
            self.data.szTip = tip;
            if unsafe { Shell_NotifyIconW(NIM_MODIFY, &self.data) } == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

impl Drop for Icon {
    fn drop(&mut self) {
        unsafe { Shell_NotifyIconW(NIM_DELETE, &self.data) };
    }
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

    fn error(&mut self, parent: HMENU, message: &str) -> io::Result<()> {
        self.errors.push(wide(message));
        let text = self.errors.last().unwrap().as_ptr();
        add(parent, MF_OWNERDRAW | MF_GRAYED, 0, text)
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

fn add(parent: HMENU, flags: MENU_ITEM_FLAGS, id: usize, text: *const u16) -> io::Result<()> {
    if unsafe { AppendMenuW(parent, flags, id, text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn label(parent: HMENU, title: &str) -> io::Result<()> {
    add(
        parent,
        MF_STRING | MF_GRAYED,
        0,
        wide(&title.replace('&', "&&")).as_ptr(),
    )
}

fn separator(parent: HMENU) -> io::Result<()> {
    add(parent, MF_SEPARATOR, 0, ptr::null())
}

fn submenu(parent: HMENU, title: &str, enabled: bool) -> io::Result<HMENU> {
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

fn summary(s: &Snapshot) -> String {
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
    let root = m.root.0;
    let tr = |zh, en| t(s.language, zh, en);
    let port_labels = port_labels(s.language);
    let port_values = ports(s);
    label(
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
    label(root, &detail)?;
    for issue in &s.port_issues {
        let label = port_values
            .iter()
            .position(|&port| port == issue.port)
            .map_or("UDP", |i| port_labels[i].as_str());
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
    m.row(
        root,
        &tr("启用键鼠共享", "Enable sharing"),
        s.sharing_enabled,
        s.ready && s.role != Role::Unselected,
        Action::Run(Command::ToggleSharing),
    )?;
    let role = submenu(root, &tr("本机角色", "Role"), s.ready)?;
    for (value, title) in [
        (Role::Server, tr("主控端", "Controller")),
        (Role::Client, tr("接收端", "Receiver")),
    ] {
        m.row(
            role,
            &title,
            value == s.role,
            true,
            Action::Run(Command::SetRole(value)),
        )?;
    }
    if !s.peers.is_empty() {
        let title = if s.role == Role::Client {
            tr("授权主控", "Controller")
        } else {
            tr("目标设备", "Target")
        };
        let target = submenu(root, &title, s.ready)?;
        let selected = s
            .layout
            .target
            .or_else(|| (s.peers.len() == 1).then(|| s.peers[0].id));
        for peer in &s.peers {
            m.row(
                target,
                &peer.name,
                selected == Some(peer.id),
                true,
                Action::Run(Command::SetTarget(peer.id)),
            )?;
        }
    }
    if s.role == Role::Server {
        let edge = submenu(root, &tr("共享边缘", "Screen edge"), s.ready)?;
        for (value, title) in [
            (Edge::Left, tr("左侧", "Left")),
            (Edge::Right, tr("右侧", "Right")),
            (Edge::Top, tr("上方", "Top")),
            (Edge::Bottom, tr("下方", "Bottom")),
        ] {
            m.row(
                edge,
                &title,
                value == s.layout.edge,
                true,
                Action::Run(Command::SetEdge(value)),
            )?;
        }
        let align = submenu(root, &tr("屏幕对齐", "Screen alignment"), s.ready)?;
        let side = matches!(s.layout.edge, Edge::Left | Edge::Right);
        for (value, title) in [
            (Alignment::Proportional, tr("按比例", "Proportional")),
            (
                Alignment::Start,
                if side {
                    tr("上对齐", "Top")
                } else {
                    tr("左对齐", "Left")
                },
            ),
            (
                Alignment::End,
                if side {
                    tr("下对齐", "Bottom")
                } else {
                    tr("右对齐", "Right")
                },
            ),
        ] {
            m.row(
                align,
                &title,
                value == s.layout.alignment,
                true,
                Action::Run(Command::SetAlignment(value)),
            )?;
        }
        if s.sharing_enabled {
            label(
                root,
                &tr("紧急暂停  Ctrl+Alt+Esc", "Emergency pause  Ctrl+Alt+Esc"),
            )?;
        }
    }
    separator(root)?;
    connections(&mut m, root, s)?;
    separator(root)?;
    label(root, &tr("偏好设置", "Preferences"))?;
    let port_line = port_labels
        .iter()
        .zip(port_values)
        .map(|(label, number)| format!("{label} {number}"))
        .collect::<Vec<_>>()
        .join(" · ");
    label(root, &port_line)?;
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
    let language = submenu(root, &tr("语言", "Language"), s.ready)?;
    for (value, title) in [
        (Language::Chinese, "简体中文"),
        (Language::English, "English"),
    ] {
        m.row(
            language,
            title,
            value == s.language,
            true,
            Action::Run(Command::SaveLanguage(value)),
        )?;
    }
    let permissions = submenu(root, &tr("系统权限", "System permissions"), true)?;
    m.row(
        permissions,
        &tr("Windows 防火墙", "Windows Firewall"),
        false,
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
        label(
            root,
            &format!(
                "{}  {} × {}",
                tr("主屏幕", "Main display"),
                screen.size.width,
                screen.size.height
            ),
        )?;
    }
    separator(root)?;
    m.row(
        root,
        &tr("退出 Mouse Keyboard", "Quit Mouse Keyboard"),
        false,
        true,
        Action::Quit,
    )?;
    Ok(m)
}

fn connections(m: &mut Menu, root: HMENU, s: &Snapshot) -> io::Result<()> {
    let tr = |zh, en| t(s.language, zh, en);
    label(root, &tr("设备与配对", "Devices & Pairing"))?;
    for address in &s.addresses {
        label(root, &format!("{address}:{}", s.port))?;
    }
    if !s.ready {
        return Ok(());
    }
    if s.role == Role::Unselected {
        label(root, &tr("请先选择本机角色", "Select a role first"))?;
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
                label(root, &format!("{name} · {code}"))?;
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
                label(root, &text)?;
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
        let remove = submenu(root, &tr("取消配对", "Unpair"), true)?;
        for peer in &s.peers {
            let confirm = submenu(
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
