use std::error::Error;
use std::sync::{Arc, Mutex};

use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
    Icon, TrayIcon, TrayIconBuilder,
};
use winit::event_loop::EventLoopProxy;

use crate::lifecycle::{Command, Page};

pub type Commands = Arc<Mutex<Vec<Command>>>;

pub struct Tray {
    _icon: TrayIcon,
}

impl Tray {
    pub fn new(
        proxy: EventLoopProxy<eframe::UserEvent>,
        commands: Commands,
    ) -> Result<Self, Box<dyn Error>> {
        let menu = Menu::new();
        let status = MenuItem::new("M1 界面预览 · 共享未实现", false, None);
        let server = MenuItem::new("Server：共享本机键鼠（未接入）", false, None);
        let client = MenuItem::new("Client：接收远端控制（未接入）", false, None);
        let sharing = MenuItem::new("开始共享（未接入）", false, None);
        let devices = MenuItem::new("设备与连接…", true, None);
        let layout = MenuItem::new("屏幕排列…", true, None);
        let preferences = MenuItem::new("偏好设置…", true, None);
        let quit = MenuItem::new("退出", true, None);
        menu.append_items(&[
            &status,
            &PredefinedMenuItem::separator(),
            &server,
            &client,
            &sharing,
            &PredefinedMenuItem::separator(),
            &devices,
            &layout,
            &preferences,
            &PredefinedMenuItem::separator(),
            &quit,
        ])?;
        let entries = [
            (devices.id().clone(), Command::Open(Page::Devices)),
            (layout.id().clone(), Command::Open(Page::Layout)),
            (preferences.id().clone(), Command::Open(Page::Preferences)),
            (quit.id().clone(), Command::Quit),
        ];
        let icon = TrayIconBuilder::new()
            .with_tooltip("mouse-keyboard · M1 界面预览")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(true)
            .with_icon_as_template(cfg!(target_os = "macos"))
            .with_icon(icon()?)
            .build()?;
        #[cfg(target_os = "windows")]
        icon.set_tooltip(Some("mouse-keyboard · M1 界面预览"))?;
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if let Some((_, command)) = entries.iter().find(|(id, _)| *id == event.id) {
                let mut pending = commands.lock().unwrap_or_else(|e| e.into_inner());
                // Coalesce page changes, but never overwrite a pending quit.
                if !pending.contains(&Command::Quit) {
                    pending.clear();
                    pending.push(*command);
                }
                drop(pending);
                let _ = proxy.send_event(eframe::UserEvent::RequestRepaint {
                    viewport_id: eframe::egui::ViewportId::ROOT,
                    when: std::time::Instant::now(),
                    cumulative_pass_nr: 0,
                });
            }
        }));
        Ok(Self { _icon: icon })
    }
}

fn icon() -> Result<Icon, tray_icon::BadIcon> {
    let mut rgba = vec![0; 32 * 32 * 4];
    for y in 0..32 {
        for x in 0..32 {
            let keyboard = (2..23).contains(&x) && (12..27).contains(&y);
            let mouse = (25..31).contains(&x) && (5..23).contains(&y);
            let key_gap = keyboard && (y == 17 || y == 22 || x == 7 || x == 13 || x == 19);
            if (keyboard || mouse) && !key_gap {
                let offset = (y * 32 + x) * 4;
                rgba[offset..offset + 4].copy_from_slice(&[65, 145, 210, 255]);
            }
        }
    }
    Icon::from_rgba(rgba, 32, 32)
}
