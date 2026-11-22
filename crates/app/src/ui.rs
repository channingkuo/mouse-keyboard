use std::{
    net::{Ipv4Addr, SocketAddrV4},
    sync::Arc,
};

use eframe::egui::{self, Color32, Frame, Margin, RichText, Ui};
use mouse_keyboard_core::{
    input::Edge, Command, Language, Pairing, Peer, Role, Runtime, SharingState, Snapshot,
    PAIRING_PORT,
};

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
    language: Language,
    name: String,
    role: Role,
    profile_base: Option<(String, Role)>,
    address: String,
    input_error: Option<String>,
    remove: Option<Peer>,
}

impl Settings {
    pub fn new(ctx: &egui::Context, runtime: Option<Arc<Runtime>>) -> Self {
        install_font(ctx);
        let mut visuals = egui::Visuals::light();
        visuals.override_text_color = Some(INK);
        visuals.selection.bg_fill = Color32::from_rgb(214, 229, 255);
        visuals.selection.stroke = egui::Stroke::new(1.0_f32, BLUE);
        ctx.set_visuals(visuals);
        ctx.style_mut(|style| {
            style.spacing.item_spacing = egui::vec2(10.0, 10.0);
            style.spacing.button_padding = egui::vec2(12.0, 7.0);
            // Egui places earlier widgets before it knows later widgets are taller.
            // Reserve the full control height before placing labels and status dots.
            style.spacing.interact_size.y = 32.0;
            style
                .text_styles
                .insert(egui::TextStyle::Body, egui::FontId::proportional(14.0));
        });
        Self {
            runtime,
            language: Language::default(),
            name: String::new(),
            role: Role::Unselected,
            profile_base: None,
            address: String::new(),
            input_error: None,
            remove: None,
        }
    }

    fn t<'a>(&self, zh: &'a str, en: &'a str) -> &'a str {
        if self.language == Language::Chinese {
            zh
        } else {
            en
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, page: &mut Page) -> bool {
        let snapshot = self
            .runtime
            .as_ref()
            .map(|runtime| runtime.snapshot())
            .unwrap_or_default();
        if snapshot.ready {
            self.language = snapshot.language;
            let current = (snapshot.name.clone(), snapshot.role);
            if self.profile_base.as_ref() != Some(&current) {
                self.name.clone_from(&snapshot.name);
                self.role = snapshot.role;
                self.profile_base = Some(current);
            }
        }
        let quit = if cfg!(target_os = "macos") {
            self.menu_navigation(ctx, page, &snapshot)
        } else {
            false
        };
        #[cfg(not(target_os = "macos"))]
        egui::SidePanel::left("settings-navigation")
            .exact_width(174.0)
            .resizable(false)
            .frame(Frame::new().fill(RAIL).inner_margin(Margin::same(17)))
            .show(ctx, |ui| {
                ui.add_space(9.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 36.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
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
                    },
                );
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
        egui::CentralPanel::default()
            .frame(Frame::new().fill(PAPER))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        Frame::new()
                            .inner_margin(Margin::same(if cfg!(target_os = "macos") {
                                15
                            } else {
                                25
                            }))
                            .show(ui, |ui| {
                                if let Some(error) =
                                    self.input_error.as_deref().or(snapshot.error.as_deref())
                                {
                                    ui.label(RichText::new(self.error_message(error)).color(RED))
                                        .on_hover_text(error);
                                }
                                match page {
                                    Page::Devices => self.devices(ui, &snapshot, page),
                                    Page::Layout => self.layout(ui, &snapshot),
                                    Page::Preferences => self.preferences(ui, &snapshot),
                                }
                            });
                    });
            });
        quit
    }

    fn menu_navigation(
        &mut self,
        ctx: &egui::Context,
        page: &mut Page,
        snapshot: &Snapshot,
    ) -> bool {
        egui::TopBottomPanel::top("menu-header")
            .exact_height(84.0)
            .frame(Frame::new().fill(Color32::WHITE).inner_margin(Margin {
                left: 15,
                right: 15,
                top: 11,
                bottom: 8,
            }))
            .show(ctx, |ui| {
                ui.label(
                    RichText::new("Mouse Keyboard")
                        .size(16.0)
                        .strong()
                        .color(INK),
                );
                ui.horizontal(|ui| {
                    for (target, name) in [
                        (Page::Devices, self.t("设备", "Devices")),
                        (Page::Layout, self.t("排列", "Displays")),
                        (Page::Preferences, self.t("偏好", "Preferences")),
                    ] {
                        let selected = *page == target;
                        let label = RichText::new(name).color(if selected { BLUE } else { MUTED });
                        let fill = if selected {
                            Color32::from_rgb(228, 236, 253)
                        } else {
                            Color32::TRANSPARENT
                        };
                        if ui
                            .add(
                                egui::Button::new(label)
                                    .fill(fill)
                                    .min_size(egui::vec2(72.0, 29.0))
                                    .corner_radius(6),
                            )
                            .clicked()
                        {
                            *page = target;
                            self.input_error = None;
                        }
                    }
                });
            });
        egui::TopBottomPanel::bottom("menu-footer")
            .exact_height(42.0)
            .frame(Frame::new().fill(Color32::WHITE).inner_margin(Margin {
                left: 15,
                right: 15,
                top: 5,
                bottom: 5,
            }))
            .show(ctx, |ui| {
                let mut quit = false;
                ui.horizontal(|ui| {
                    let (_, rect) = ui.allocate_space(egui::vec2(9.0, 12.0));
                    let available = matches!(
                        snapshot.sharing_state,
                        SharingState::Connected { .. } | SharingState::Listening
                    );
                    ui.painter().circle_filled(
                        rect.center(),
                        3.5,
                        if available { GREEN } else { MUTED },
                    );
                    let text = if available {
                        self.t("共享已就绪", "Sharing ready")
                    } else if snapshot.sharing_enabled {
                        self.t("等待设备", "Waiting for device")
                    } else {
                        self.t("后台运行中", "Running in menu bar")
                    };
                    ui.label(RichText::new(text).size(12.0).color(MUTED));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        quit = ui.button(self.t("退出", "Quit")).clicked();
                    });
                });
                quit
            })
            .inner
    }

    fn title(&self, ui: &mut Ui, zh: &str, en: &str) {
        ui.label(
            RichText::new(self.t(zh, en))
                .size(if cfg!(target_os = "macos") {
                    23.0
                } else {
                    30.0
                })
                .strong(),
        );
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
                    "从「排列」选择目标设备和共享方向。",
                    "Choose a target and shared edge in Displays.",
                ))
                .size(13.0)
                .color(MUTED),
            );
        });
        if snapshot.ready && snapshot.role != Role::Unselected {
            self.sharing_controls(ui, snapshot);
        }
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
                                self.input_error = Some("请输入 IPv4 地址，可附带端口。".into());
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

    fn sharing_controls(&mut self, ui: &mut Ui, snapshot: &Snapshot) {
        card(ui, |ui| {
            let (description, color) = match &snapshot.sharing_state {
                SharingState::Off => (self.t("共享已关闭", "Sharing is off").to_owned(), MUTED),
                SharingState::Starting => {
                    (self.t("正在准备共享", "Starting sharing").to_owned(), MUTED)
                }
                SharingState::AwaitingPeer => (
                    self.t("等待已配对设备开启共享", "Waiting for a paired device")
                        .to_owned(),
                    MUTED,
                ),
                SharingState::Listening => (
                    self.t("正在等待主控端", "Waiting for controller")
                        .to_owned(),
                    BLUE,
                ),
                SharingState::Connected { peer, paused, .. } => {
                    let label = if *paused {
                        self.t("配置中，输入已暂停", "Input paused for settings")
                    } else {
                        self.t("已连接", "Connected")
                    };
                    (
                        format!("{label}  ·  {peer}"),
                        if *paused { MUTED } else { GREEN },
                    )
                }
                SharingState::Failed(error) => (self.error_message(error).to_owned(), RED),
                SharingState::Emergency => (
                    self.t("已用快捷键暂停", "Paused by shortcut").to_owned(),
                    MUTED,
                ),
            };
            ui.horizontal_wrapped(|ui| {
                let status = ui.label(RichText::new(description).strong().color(color));
                if let SharingState::Failed(error) = &snapshot.sharing_state {
                    status.on_hover_text(error);
                }
                let label = if snapshot.sharing_enabled {
                    self.t("暂停共享", "Pause sharing")
                } else {
                    self.t("开启共享", "Start sharing")
                };
                if ui
                    .add_enabled(
                        snapshot.ready && snapshot.role != Role::Unselected,
                        action(label),
                    )
                    .clicked()
                {
                    self.send(Command::ToggleSharing);
                }
            });
            ui.label(
                RichText::new(self.t(
                    "两端均需开启共享。主控端可用 Ctrl + Alt + Esc 立即暂停。",
                    "Enable sharing on both devices. Ctrl + Alt + Esc pauses the controller.",
                ))
                .size(13.0)
                .color(MUTED),
            );
        });
    }

    fn layout(&mut self, ui: &mut Ui, snapshot: &Snapshot) {
        self.title(ui, "屏幕排列", "Displays");
        if snapshot.peers.is_empty() {
            card(ui, |ui| {
                self.screen_map(ui, snapshot, None, &mut Edge::Right);
                ui.label(self.t(
                    "先在「设备与连接」配对另一台设备。",
                    "Pair another device in Devices to arrange displays.",
                ));
            });
            return;
        }
        self.sharing_controls(ui, snapshot);
        ui.add_space(6.0);
        let mut layout = snapshot.layout;
        let mut changed = false;
        let selected = snapshot
            .peers
            .iter()
            .find(|peer| Some(peer.id) == layout.target)
            .or_else(|| snapshot.peers.first().filter(|_| snapshot.peers.len() == 1));
        card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let label = if snapshot.role == Role::Client {
                    self.t("授权主控", "Controller")
                } else {
                    self.t("目标设备", "Target device")
                };
                ui.label(RichText::new(label).strong());
                let previous = layout.target;
                egui::ComboBox::from_id_salt("shared-device")
                    .selected_text(selected.map_or(
                        self.t("选择已配对设备", "Select a paired device"),
                        |peer| &peer.name,
                    ))
                    .show_ui(ui, |ui| {
                        for peer in &snapshot.peers {
                            ui.selectable_value(&mut layout.target, Some(peer.id), &peer.name);
                        }
                    });
                changed |= previous != layout.target;
            });
            if snapshot.role != Role::Client {
                let before = layout.edge;
                let selected = snapshot
                    .peers
                    .iter()
                    .find(|peer| Some(peer.id) == layout.target)
                    .or(selected);
                if let Some(peer) = selected {
                    self.screen_map(ui, snapshot, Some(&peer.name), &mut layout.edge);
                }
                ui.horizontal_wrapped(|ui| {
                    for (edge, caption) in [
                        (Edge::Left, self.t("左侧", "Left")),
                        (Edge::Right, self.t("右侧", "Right")),
                        (Edge::Top, self.t("上方", "Top")),
                        (Edge::Bottom, self.t("下方", "Bottom")),
                    ] {
                        ui.selectable_value(&mut layout.edge, edge, caption);
                    }
                });
                ui.label(RichText::new(self.t("拖动目标屏幕或选择方向。将指针推过蓝色边即可切换。", "Drag the target display or select a side. Move the pointer through the blue edge to switch.")).size(13.0).color(MUTED));
                changed |= before != layout.edge;
            } else {
                ui.label(RichText::new(self.t("切换方向由主控端设置。本机只接受选定主控端的输入。", "The controller chooses the shared edge. This device accepts input from one selected controller.")).color(MUTED));
            }
        });
        if changed {
            self.send(Command::SaveLayout(layout));
        }
    }

    fn screen_map(
        &self,
        ui: &mut Ui,
        snapshot: &Snapshot,
        remote_name: Option<&str>,
        edge: &mut Edge,
    ) {
        let (id, canvas) = ui.allocate_space(egui::vec2(ui.available_width(), 195.0));
        let painter = ui.painter();
        painter.rect_filled(canvas, 8, PAPER);
        let center = canvas.center();
        let tile = egui::vec2((canvas.width() / 3.0).clamp(80.0, 146.0), 64.0);
        let local = egui::Rect::from_center_size(center, tile);
        let shift = match *edge {
            Edge::Left => egui::vec2(-tile.x - 10.0, 0.0),
            Edge::Right => egui::vec2(tile.x + 10.0, 0.0),
            Edge::Top => egui::vec2(0.0, -tile.y - 10.0),
            Edge::Bottom => egui::vec2(0.0, tile.y + 10.0),
        };
        // Center both tiles as a group so vertical arrangements fit the panel.
        let local = local.translate(-shift * 0.5);
        let remote = local.translate(shift);
        let response = ui.interact(
            remote,
            id.with("remote-display"),
            if remote_name.is_some() {
                egui::Sense::drag()
            } else {
                egui::Sense::hover()
            },
        );
        let fill = if remote_name.is_none() {
            MUTED
        } else if response.dragged() {
            Color32::from_rgb(27, 69, 167)
        } else {
            BLUE
        };
        painter.rect_filled(local, 7, RAIL);
        let remote = if response.dragged() {
            let center = remote.center() + response.drag_delta();
            let center = center.clamp(canvas.min + tile * 0.5, canvas.max - tile * 0.5);
            egui::Rect::from_center_size(center, tile)
        } else {
            remote
        };
        painter.rect_filled(remote, 7, fill);
        painter.line_segment(
            [
                local.center() + shift * 0.44,
                remote.center() - shift * 0.44,
            ],
            egui::Stroke::new(3.0_f32, BLUE),
        );
        let geometry = snapshot
            .screen
            .as_ref()
            .map(|s| format!("{} × {}", s.size.width, s.size.height));
        let remote_size = match snapshot.sharing_state {
            SharingState::Connected {
                remote_size: Some(size),
                ..
            } => Some(format!("{} × {}", size.width, size.height)),
            _ => None,
        };
        for (rect, title, size) in [
            (local, self.t("本机主屏", "Local primary"), geometry),
            (
                remote,
                remote_name.unwrap_or(self.t("待配对", "Not paired")),
                remote_size,
            ),
        ] {
            let mut title = egui::text::LayoutJob::simple(
                title.to_owned(),
                egui::FontId::proportional(14.0),
                Color32::WHITE,
                rect.width() - 16.0,
            );
            title.wrap.max_rows = 1;
            title.wrap.break_anywhere = true;
            let galley = painter.layout_job(title);
            let text_rect = egui::Align2::CENTER_CENTER
                .anchor_size(rect.center_top() + egui::vec2(0.0, 23.0), galley.size());
            painter.galley(text_rect.min, galley, Color32::WHITE);
            painter.text(
                rect.center_bottom() - egui::vec2(0.0, 19.0),
                egui::Align2::CENTER_CENTER,
                size.as_deref().unwrap_or("–"),
                egui::FontId::proportional(12.0),
                Color32::from_rgb(216, 229, 255),
            );
        }
        if let Some(pointer) = ui
            .input(|input| input.pointer.latest_pos())
            .filter(|_| response.drag_stopped())
        {
            let delta = pointer - local.center();
            *edge = if delta.x.abs() / tile.x > delta.y.abs() / tile.y {
                if delta.x < 0.0 {
                    Edge::Left
                } else {
                    Edge::Right
                }
            } else if delta.y < 0.0 {
                Edge::Top
            } else {
                Edge::Bottom
            };
        }
    }

    fn preferences(&mut self, ui: &mut Ui, snapshot: &Snapshot) {
        self.title(ui, "偏好设置", "Preferences");
        section(ui, self.t("外观与语言", "Appearance and language"));
        card(ui, |ui| {
            ui.add_enabled_ui(snapshot.ready, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(self.t("界面语言", "Language")).strong());
                    let mut language = self.language;
                    egui::ComboBox::from_id_salt("interface-language")
                        .selected_text(match language {
                            Language::Chinese => "简体中文",
                            Language::English => "English",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut language, Language::Chinese, "简体中文");
                            ui.selectable_value(&mut language, Language::English, "English");
                        });
                    if language != self.language {
                        self.send(Command::SaveLanguage(language));
                    }
                });
                ui.label(
                    RichText::new(self.t(
                        "切换后立即生效，重启后保留。",
                        "Changes apply immediately and are kept after restart.",
                    ))
                    .size(13.0)
                    .color(MUTED),
                );
            });
        });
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

    fn error_message<'a>(&self, error: &'a str) -> &'a str {
        if self.language == Language::Chinese {
            return error;
        }
        match error {
            "请输入 IPv4 地址，可附带端口。" => "Enter an IPv4 address and optional port.",
            "请输入本地 IPv4 地址及有效端口。" => "Enter a local IPv4 address and valid port.",
            "设备名称须为 1–32 个字符。" => "Use a device name of 1–32 characters.",
            "请先选择本机角色。" | "请先在偏好设置中选择设备角色。" => "Choose a device role in Preferences first.",
            "请先配对目标设备。" => "Pair the target device first.",
            "当前环境没有键鼠接口。" => "Input sharing is unavailable in this environment.",
            "设备角色不匹配，请分别选择主控端和接收端。" => "Choose Controller on one device and Receiver on the other.",
            _ => "The operation failed. Check permissions, the local network and settings. Hover for technical details.",
        }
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
    ui.add(action(label))
}

fn action(label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).color(Color32::WHITE))
        .fill(BLUE)
        .min_size(egui::vec2(84.0, 32.0))
        .corner_radius(6)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_text_and_action_share_the_same_vertical_center() {
        let ctx = egui::Context::default();
        let _settings = Settings::new(&ctx, None);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let label = ui.label("Sharing is off").rect;
                    let button = primary(ui, "Start sharing").rect;
                    assert!(
                        (label.center().y - button.center().y).abs() < 1.0,
                        "label {label:?}, button {button:?}"
                    );
                });
            });
        });
    }

    fn text_rect(shapes: &[egui::epaint::ClippedShape], caption: &str) -> egui::Rect {
        fn find(shape: &egui::Shape, caption: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text) if text.galley.text() == caption => {
                    Some(egui::Rect::from_min_size(text.pos, text.galley.size()))
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, caption)),
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|shape| find(&shape.shape, caption))
            .unwrap_or_else(|| panic!("text not rendered: {caption}"))
    }

    #[test]
    fn rendered_sharing_and_footer_text_are_centered_in_both_languages() {
        for (language, status, action, footer, quit) in [
            (
                Language::Chinese,
                "共享已关闭",
                "开启共享",
                "后台运行中",
                "退出",
            ),
            (
                Language::English,
                "Sharing is off",
                "Start sharing",
                "Running in menu bar",
                "Quit",
            ),
        ] {
            let ctx = egui::Context::default();
            let mut settings = Settings::new(&ctx, None);
            settings.language = language;
            let snapshot = Snapshot {
                ready: true,
                role: Role::Server,
                ..Snapshot::default()
            };
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(460.0, 560.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    settings.menu_navigation(ctx, &mut Page::Devices, &snapshot);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        settings.sharing_controls(ui, &snapshot);
                    });
                },
            );
            for (a, b) in [(status, action), (footer, quit)] {
                let a = text_rect(&output.shapes, a);
                let b = text_rect(&output.shapes, b);
                assert!(
                    (a.center().y - b.center().y).abs() < 1.0,
                    "{language:?}: {a:?} vs {b:?}"
                );
            }
            let footer = text_rect(&output.shapes, footer);
            assert!((footer.left() - 34.0).abs() < 1.0);
            assert!(footer.bottom() <= 555.0);
        }
    }

    #[test]
    fn display_names_fit_inside_their_tiles() {
        let ctx = egui::Context::default();
        let settings = Settings::new(&ctx, None);
        let name = "WWWWWWWWWWWWWW";
        let mut max_width = 0.0;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(460.0, 560.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    max_width = (ui.available_width() / 3.0).clamp(80.0, 146.0) - 16.0;
                    settings.screen_map(ui, &Snapshot::default(), Some(name), &mut Edge::Right);
                });
            },
        );
        assert!(text_rect(&output.shapes, name).width() <= max_width + 1.0);
    }

    #[test]
    fn unreadable_font_contents_are_rejected_before_egui_registration() {
        assert!(validated_font(Vec::new()).is_none());
        assert!(validated_font(b"truncated font".to_vec()).is_none());
    }
}
