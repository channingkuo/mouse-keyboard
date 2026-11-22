use std::{
    net::{Ipv4Addr, SocketAddrV4},
    sync::Arc,
};

use eframe::egui::{self, Color32, Frame, Margin, RichText, Ui};
use mouse_keyboard_core::{Command, Pairing, Peer, Role, Runtime, Snapshot, PAIRING_PORT};

use crate::lifecycle::Page;

pub fn install_font(ctx: &egui::Context) -> bool {
    #[cfg(target_os = "macos")]
    let paths = [
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/STHeiti Light.ttc",
    ];
    #[cfg(target_os = "windows")]
    let paths = {
        let windows = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
        let fonts = std::path::PathBuf::from(windows).join("Fonts");
        [fonts.join("msyh.ttc"), fonts.join("simhei.ttf")]
    };
    for path in paths {
        if let Some(font) = std::fs::read(path).ok().and_then(validated_font) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert("system-cjk".into(), font.into());
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .push("system-cjk".into());
            ctx.set_fonts(fonts);
            return true;
        }
    }
    false
}

pub fn report_startup_error(message: &str) {
    eprintln!("{message}");
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
        let message: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
        let title: Vec<u16> = "mouse-keyboard".encode_utf16().chain(Some(0)).collect();
        // Both UTF-16 buffers are NUL-terminated and live for the synchronous dialog.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                message.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

fn validated_font(bytes: Vec<u8>) -> Option<egui::FontData> {
    ab_glyph::FontRef::try_from_slice_and_index(&bytes, 0).ok()?;
    Some(egui::FontData::from_owned(bytes))
}

const RAIL: Color32 = Color32::from_rgb(28, 38, 53);
const PAPER: Color32 = Color32::from_rgb(239, 242, 246);
const INK: Color32 = Color32::from_rgb(22, 36, 56);
const MUTED: Color32 = Color32::from_rgb(76, 91, 112);
const BLUE: Color32 = Color32::from_rgb(40, 92, 208);
const LINE: Color32 = Color32::from_rgb(216, 225, 236);
const GREEN: Color32 = Color32::from_rgb(25, 113, 81);
const RED: Color32 = Color32::from_rgb(170, 55, 42);

pub struct Settings {
    runtime: Option<Arc<Runtime>>,
    zh: bool,
    name: String,
    role: Role,
    profile_base: Option<(String, Role)>,
    address: String,
    input_error: Option<String>,
    remove: Option<Peer>,
}

impl Settings {
    pub fn new(ctx: &egui::Context, runtime: Option<Arc<Runtime>>) -> Self {
        let zh = install_font(ctx);
        let mut visuals = egui::Visuals::light();
        visuals.override_text_color = Some(INK);
        visuals.selection.bg_fill = Color32::from_rgb(214, 229, 255);
        visuals.selection.stroke = egui::Stroke::new(1.0_f32, BLUE);
        ctx.set_visuals(visuals);
        ctx.style_mut(|style| {
            style.spacing.item_spacing = egui::vec2(10.0, 10.0);
            style.spacing.button_padding = egui::vec2(12.0, 7.0);
            style
                .text_styles
                .insert(egui::TextStyle::Body, egui::FontId::proportional(14.0));
        });
        Self {
            runtime,
            zh,
            name: String::new(),
            role: Role::Unselected,
            profile_base: None,
            address: String::new(),
            input_error: None,
            remove: None,
        }
    }

    fn t<'a>(&self, zh: &'a str, en: &'a str) -> &'a str {
        if self.zh {
            zh
        } else {
            en
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, page: &mut Page) {
        let snapshot = self
            .runtime
            .as_ref()
            .map(|runtime| runtime.snapshot())
            .unwrap_or_default();
        if snapshot.ready {
            let current = (snapshot.name.clone(), snapshot.role);
            if self.profile_base.as_ref() != Some(&current) {
                self.name.clone_from(&snapshot.name);
                self.role = snapshot.role;
                self.profile_base = Some(current);
            }
        }
        egui::SidePanel::left("settings-navigation")
            .exact_width(174.0)
            .resizable(false)
            .frame(Frame::new().fill(RAIL).inner_margin(Margin::same(17)))
            .show(ctx, |ui| {
                ui.add_space(9.0);
                ui.horizontal(|ui| {
                    let (_, rect) = ui.allocate_space(egui::vec2(27.0, 24.0));
                    let paint = ui.painter();
                    paint.rect_filled(
                        egui::Rect::from_min_size(
                            rect.min + egui::vec2(1.0, 4.0),
                            egui::vec2(17.0, 12.0),
                        ),
                        2.0,
                        Color32::from_rgb(129, 173, 255),
                    );
                    paint.rect_filled(
                        egui::Rect::from_min_size(
                            rect.min + egui::vec2(11.0, 12.0),
                            egui::vec2(15.0, 10.0),
                        ),
                        2.0,
                        Color32::WHITE,
                    );
                    ui.label(
                        RichText::new("Mouse\nKeyboard")
                            .size(15.0)
                            .strong()
                            .color(Color32::WHITE),
                    );
                });
                ui.add_space(22.0);
                for (target, label) in [
                    (Page::Devices, self.t("设备与连接", "Devices")),
                    (Page::Layout, self.t("屏幕排列", "Displays")),
                    (Page::Preferences, self.t("偏好设置", "Preferences")),
                ] {
                    let fill = if *page == target {
                        Color32::from_rgb(49, 67, 91)
                    } else {
                        Color32::TRANSPARENT
                    };
                    let button =
                        egui::Button::new(RichText::new(label).size(14.0).color(Color32::WHITE))
                            .fill(fill)
                            .min_size(egui::vec2(139.0, 36.0))
                            .corner_radius(6);
                    if ui.add(button).clicked() {
                        *page = target;
                        self.input_error = None;
                    }
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.label(
                        RichText::new(self.t("关窗后继续运行", "Runs in the tray"))
                            .color(Color32::from_rgb(193, 204, 222))
                            .size(12.0),
                    );
                });
            });
        egui::CentralPanel::default().frame(Frame::new().fill(PAPER))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    Frame::new().inner_margin(Margin::same(25)).show(ui, |ui| {
                        if let Some(error) = self.input_error.as_deref().or(snapshot.error.as_deref()) {
                            let message = if self.zh { error } else {
                                self.t("", "The operation could not be completed. Check the local network or restore the settings files as described in the README.")
                            };
                            ui.label(RichText::new(message).color(RED));
                        }
                        match page {
                            Page::Devices => self.devices(ui, &snapshot, page),
                            Page::Layout => {
                                self.title(ui, "屏幕排列", "Displays");
                                card(ui, |ui| {
                                    ui.label(self.t("接入键鼠共享后，可在这里排列本机和远端屏幕。", "Arrange local and remote displays when input sharing becomes available."));
                                });
                            }
                            Page::Preferences => self.preferences(ui, &snapshot),
                        }
                    });
                });
            });
    }

    fn title(&self, ui: &mut Ui, zh: &str, en: &str) {
        ui.label(RichText::new(self.t(zh, en)).size(30.0).strong());
        ui.add_space(4.0);
    }

    fn devices(&mut self, ui: &mut Ui, snapshot: &Snapshot, page: &mut Page) {
        self.title(ui, "设备与连接", "Devices");
        card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let color = if snapshot.ready { GREEN } else { MUTED };
                let (_, dot) = ui.allocate_space(egui::vec2(10.0, 16.0));
                ui.painter().circle_filled(dot.center(), 4.0, color);
                ui.label(
                    RichText::new(if snapshot.ready {
                        self.t("局域网发现已开启", "LAN discovery active")
                    } else if snapshot.error.is_some() {
                        self.t("后台服务未启动", "Service stopped")
                    } else {
                        self.t("正在启动后台服务", "Starting service")
                    })
                    .strong()
                    .color(color),
                );
                if snapshot.ready {
                    ui.label(RichText::new(&snapshot.name).color(MUTED));
                    ui.label(RichText::new(self.role_label(snapshot.role)).color(MUTED));
                }
            });
            if !snapshot.addresses.is_empty() {
                let addresses = snapshot
                    .addresses
                    .iter()
                    .map(|ip| SocketAddrV4::new(*ip, snapshot.port).to_string())
                    .collect::<Vec<_>>()
                    .join(" / ");
                ui.label(
                    RichText::new(format!("{}  {}", self.t("本机地址", "Local IP"), addresses))
                        .size(12.0)
                        .color(MUTED),
                );
            }
            ui.label(
                RichText::new(self.t(
                    "已配对设备将在键鼠共享接入后可用。",
                    "Paired devices will be available when input sharing is added.",
                ))
                .size(13.0)
                .color(MUTED),
            );
        });
        ui.add_space(5.0);

        if snapshot.ready && snapshot.role == Role::Unselected {
            ui.label(self.t(
                "先选择本机角色，再开始配对。",
                "Choose this device’s role to start pairing.",
            ));
            if primary(ui, self.t("选择角色", "Choose role")).clicked() {
                *page = Page::Preferences;
            }
        } else if snapshot.ready {
            self.pairing(ui, snapshot);
        }

        section(ui, self.t("附近设备", "Nearby devices"));
        card(ui, |ui| {
            if snapshot.candidates.is_empty() {
                ui.label(RichText::new(self.t("暂无附近设备", "No nearby devices")).strong());
                ui.label(RichText::new(self.t("两台设备连接同一局域网后，可刷新列表或手动输入对端地址。", "Connect both devices to the same LAN, then refresh or enter the peer address.")).color(MUTED));
            }
            for (i, candidate) in snapshot.candidates.iter().enumerate() {
                if i > 0 {
                    ui.separator();
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(&candidate.name).strong());
                    ui.label(
                        RichText::new(format!(
                            "{}  |  {}",
                            self.role_label(candidate.role),
                            candidate.address
                        ))
                        .size(12.0)
                        .color(MUTED),
                    );
                    let compatible = matches!(
                        (snapshot.role, candidate.role),
                        (Role::Server, Role::Client) | (Role::Client, Role::Server)
                    );
                    if ui
                        .add_enabled(
                            compatible && snapshot.pairing == Pairing::Idle,
                            egui::Button::new(self.t("发起配对", "Pair")),
                        )
                        .clicked()
                    {
                        self.send(Command::Pair(candidate.address, Some(candidate.id)));
                    }
                });
            }
            if ui
                .add_enabled(snapshot.ready, egui::Button::new(self.t("刷新", "Refresh")))
                .clicked()
            {
                self.send(Command::Scan);
            }
        });
        section(ui, self.t("已配对设备", "Paired devices"));
        card(ui, |ui| {
            if snapshot.peers.is_empty() {
                ui.label(RichText::new(self.t("暂无已配对设备", "No paired devices")).color(MUTED));
            }
            for (i, peer) in snapshot.peers.iter().enumerate() {
                if i > 0 {
                    ui.separator();
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(&peer.name).strong());
                    ui.label(RichText::new(self.role_label(peer.role)).color(MUTED));
                    if ui.button(self.t("移除配对", "Unpair")).clicked() {
                        self.remove = Some(peer.clone());
                    }
                });
            }
            if let Some(peer) = self.remove.clone() {
                ui.separator();
                ui.label(format!("{} {}", self.t("移除配对", "Unpair"), peer.name));
                ui.horizontal(|ui| {
                    if ui.button(self.t("确认移除", "Remove")).clicked() {
                        self.send(Command::Remove(peer.id));
                        self.remove = None;
                    }
                    if ui.button(self.t("取消", "Cancel")).clicked() {
                        self.remove = None;
                    }
                });
            }
        });
    }

    fn pairing(&mut self, ui: &mut Ui, snapshot: &Snapshot) {
        card(ui, |ui| match &snapshot.pairing {
            Pairing::Idle => {
                ui.horizontal_wrapped(|ui| {
                    if primary(ui, self.t("接收配对", "Receive pairing")).clicked() {
                        self.send(Command::Arm);
                    }
                    ui.label(
                        RichText::new(self.t(
                            "在另一台设备发起配对。",
                            "Start pairing on the other device.",
                        ))
                        .color(MUTED),
                    );
                });
                ui.collapsing(self.t("手动添加", "Add by address"), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.address)
                                .desired_width(190.0)
                                .hint_text("192.168.1.20:47834"),
                        );
                        if ui.button(self.t("发起配对", "Pair")).clicked() {
                            if let Some(addr) = parse_address(&self.address) {
                                self.send(Command::Pair(addr, None));
                            } else {
                                self.input_error = Some(
                                    self.t(
                                        "请输入 IPv4 地址，可附带端口。",
                                        "Enter an IPv4 address and optional port.",
                                    )
                                    .into(),
                                );
                            }
                        }
                    });
                });
            }
            Pairing::Listening => {
                ui.label(
                    RichText::new(self.t("正在等待配对请求", "Waiting for a pairing request"))
                        .strong(),
                );
                ui.label(format!(
                    "{} {}",
                    self.t(
                        "请在另一台设备发起配对，接收窗口为 60 秒。本机端口",
                        "Start pairing on the other device within 60 seconds. Local port"
                    ),
                    snapshot.port
                ));
                self.cancel_button(ui);
            }
            Pairing::Connecting => {
                ui.label(self.t("正在建立配对连接…", "Establishing pairing connection…"));
                self.cancel_button(ui);
            }
            Pairing::Compare { token, name, code } => {
                ui.label(RichText::new(name).size(18.0).strong());
                ui.label(self.t(
                    "请核对另一台设备显示的完整校验码。两端都确认后才保存配对。",
                    "Compare the full code on the other device. Both devices must confirm to pair.",
                ));
                ui.label(RichText::new(code).monospace().size(23.0).color(BLUE));
                ui.horizontal_wrapped(|ui| {
                    if primary(ui, self.t("校验码一致", "Codes match")).clicked() {
                        self.send(Command::Decide {
                            token: *token,
                            approve: true,
                        });
                    }
                    self.cancel_button(ui);
                });
            }
            Pairing::Confirmed { .. } => {
                ui.label(self.t(
                    "已确认，等待另一台设备。",
                    "Confirmed. Waiting for the other device.",
                ));
                self.cancel_button(ui);
            }
        });
    }

    fn preferences(&mut self, ui: &mut Ui, snapshot: &Snapshot) {
        self.title(ui, "偏好设置", "Preferences");
        section(ui, self.t("本机资料", "This device"));
        card(ui, |ui| {
            ui.add_enabled_ui(snapshot.ready, |ui| {
                ui.label(RichText::new(self.t("设备名称", "Device name")).strong());
                ui.add(egui::TextEdit::singleline(&mut self.name).char_limit(32).desired_width(270.0));
                ui.add_space(6.0);
                ui.label(RichText::new(self.t("设备角色", "Device role")).strong());
                let labels = [
                    (Role::Unselected, self.role_label(Role::Unselected)),
                    (Role::Server, self.role_label(Role::Server)),
                    (Role::Client, self.role_label(Role::Client)),
                ];
                ui.horizontal_wrapped(|ui| {
                    for (role, label) in labels { ui.selectable_value(&mut self.role, role, label); }
                });
                ui.label(RichText::new(self.t("主控端发出键鼠操作，接收端使用远端键鼠。切换角色会保留已有配对。", "The controller shares input with the receiver. Changing role preserves pairings.")).size(13.0).color(MUTED));
                if primary(ui, self.t("保存资料", "Save profile")).clicked() {
                    self.send(Command::SaveProfile { name: self.name.clone(), role: self.role });
                }
            });
        });
    }

    fn role_label(&self, role: Role) -> &'static str {
        match role {
            Role::Unselected => self.t("未选角色", "No role selected"),
            Role::Server => self.t("主控端", "Controller"),
            Role::Client => self.t("接收端", "Receiver"),
        }
    }

    fn cancel_button(&mut self, ui: &mut Ui) {
        if ui.button(self.t("取消配对", "Cancel pairing")).clicked() {
            self.send(Command::Cancel);
        }
    }

    fn send(&mut self, command: Command) {
        if let Some(runtime) = &self.runtime {
            self.input_error = runtime.send(command).err().map(str::to_owned);
        }
    }
}

fn parse_address(value: &str) -> Option<SocketAddrV4> {
    let value = value.trim();
    value.parse().ok().or_else(|| {
        value
            .parse::<Ipv4Addr>()
            .ok()
            .map(|ip| SocketAddrV4::new(ip, PAIRING_PORT))
    })
}

fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(Color32::WHITE)
        .stroke(egui::Stroke::new(1.0_f32, LINE))
        .corner_radius(9)
        .inner_margin(Margin::same(15))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui);
        });
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(9.0);
    ui.label(RichText::new(title).size(17.0).strong());
}

fn primary(ui: &mut Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).color(Color32::WHITE))
            .fill(BLUE)
            .min_size(egui::vec2(84.0, 32.0))
            .corner_radius(6),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_font_contents_are_rejected_before_egui_registration() {
        assert!(validated_font(Vec::new()).is_none());
        assert!(validated_font(b"truncated font".to_vec()).is_none());
    }
}
