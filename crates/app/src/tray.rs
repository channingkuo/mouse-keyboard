#[cfg(target_os = "windows")]
use std::error::Error;
use std::sync::{Arc, Mutex};

#[cfg(target_os = "windows")]
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
    Icon, TrayIcon, TrayIconBuilder,
};
use winit::event_loop::EventLoopProxy;

use crate::lifecycle::Command;
#[cfg(target_os = "windows")]
use crate::lifecycle::Page;

pub type Commands = Arc<Mutex<Vec<Command>>>;

#[cfg(target_os = "windows")]
pub struct Tray {
    _icon: TrayIcon,
    language: Option<mouse_keyboard_core::Language>,
    labels: Vec<(MenuItem, &'static str, &'static str)>,
}

#[cfg(target_os = "windows")]
impl Tray {
    pub fn new(
        proxy: EventLoopProxy<eframe::UserEvent>,
        commands: Commands,
    ) -> Result<Self, Box<dyn Error>> {
        let menu = Menu::new();
        let status = MenuItem::new("局域网设备管理", false, None);
        let server = MenuItem::new("主控端与接收端可在偏好设置切换", false, None);
        let sharing = MenuItem::new("开始或暂停键鼠共享", true, None);
        let devices = MenuItem::new("设备与连接…", true, None);
        let layout = MenuItem::new("屏幕排列…", true, None);
        let preferences = MenuItem::new("偏好设置…", true, None);
        let quit = MenuItem::new("退出", true, None);
        menu.append_items(&[
            &status,
            &PredefinedMenuItem::separator(),
            &server,
            &sharing,
            &PredefinedMenuItem::separator(),
            &devices,
            &layout,
            &preferences,
            &PredefinedMenuItem::separator(),
            &quit,
        ])?;
        let entries = [
            (sharing.id().clone(), Command::ToggleSharing),
            (devices.id().clone(), Command::Open(Page::Devices)),
            (layout.id().clone(), Command::Open(Page::Layout)),
            (preferences.id().clone(), Command::Open(Page::Preferences)),
            (quit.id().clone(), Command::Quit),
        ];
        let icon = TrayIconBuilder::new()
            .with_tooltip("mouse-keyboard")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(true)
            .with_icon(icon()?)
            .build()?;
        #[cfg(target_os = "windows")]
        icon.set_tooltip(Some("mouse-keyboard"))?;
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if let Some((_, command)) = entries.iter().find(|(id, _)| *id == event.id) {
                queue(&commands, &proxy, *command);
            }
        }));
        Ok(Self {
            _icon: icon,
            language: None,
            labels: vec![
                (status, "局域网设备管理", "LAN devices"),
                (
                    server,
                    "主控端与接收端可在偏好设置切换",
                    "Choose Controller or Receiver in Preferences",
                ),
                (
                    sharing,
                    "开始或暂停键鼠共享",
                    "Start or pause input sharing",
                ),
                (devices, "设备与连接…", "Devices…"),
                (layout, "屏幕排列…", "Displays…"),
                (preferences, "偏好设置…", "Preferences…"),
                (quit, "退出", "Quit"),
            ],
        })
    }
    pub fn set_language(&mut self, language: mouse_keyboard_core::Language) {
        if self.language == Some(language) {
            return;
        }
        for (item, zh, en) in &self.labels {
            item.set_text(if language == mouse_keyboard_core::Language::Chinese {
                zh
            } else {
                en
            });
        }
        self.language = Some(language);
    }
}

pub fn queue(commands: &Commands, proxy: &EventLoopProxy<eframe::UserEvent>, command: Command) {
    let mut pending = commands.lock().unwrap_or_else(|e| e.into_inner());
    if !pending.contains(&Command::Quit) {
        pending.clear();
        pending.push(command);
    }
    drop(pending);
    let _ = proxy.send_event(eframe::UserEvent::RequestRepaint {
        viewport_id: eframe::egui::ViewportId::ROOT,
        when: std::time::Instant::now(),
        cumulative_pass_nr: 0,
    });
}

#[cfg(target_os = "windows")]
fn icon() -> Result<Icon, tray_icon::BadIcon> {
    Icon::from_rgba(include_bytes!("../../../assets/tray.rgba").to_vec(), 32, 32)
}

#[cfg(target_os = "macos")]
pub use status_item::Tray;

#[cfg(target_os = "macos")]
mod status_item {
    use objc2::{
        define_class, msg_send, rc::Retained, sel, AnyThread, DefinedClass, MainThreadMarker,
        MainThreadOnly,
    };
    use objc2_app_kit::{NSImage, NSStatusBar, NSStatusItem};
    use objc2_foundation::{NSData, NSObject, NSSize, NSString};

    use super::{queue, Command, Commands, EventLoopProxy};

    struct ActionState {
        commands: Commands,
        proxy: EventLoopProxy<eframe::UserEvent>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[ivars = ActionState]
        struct StatusAction;

        impl StatusAction {
            #[unsafe(method(togglePanel:))]
            fn toggle_panel(&self, _sender: &objc2::runtime::AnyObject) {
                let state = self.ivars();
                queue(&state.commands, &state.proxy, Command::TogglePanel);
            }
        }
    );

    pub struct Tray {
        bar: Retained<NSStatusBar>,
        item: Retained<NSStatusItem>,
        _action: Retained<StatusAction>,
    }

    impl Tray {
        pub fn new(
            proxy: EventLoopProxy<eframe::UserEvent>,
            commands: Commands,
        ) -> Result<Self, Box<dyn std::error::Error>> {
            let marker = MainThreadMarker::new().ok_or("status item requires main thread")?;
            let data = NSData::with_bytes(include_bytes!("../../../assets/tray-template.png"));
            let image =
                NSImage::initWithData(NSImage::alloc(), &data).ok_or("invalid tray image")?;
            image.setTemplate(true);
            image.setSize(NSSize::new(18.0, 18.0));
            let bar = NSStatusBar::systemStatusBar();
            let item = bar.statusItemWithLength(28.0);
            let button = item.button(marker).ok_or("missing system status button")?;
            let action: Retained<StatusAction> = unsafe {
                msg_send![
                    super(StatusAction::alloc(marker).set_ivars(ActionState { commands, proxy })),
                    init
                ]
            };
            // AppKit does not retain the target. Tray owns it for the status item's lifetime.
            unsafe {
                button.setImage(Some(&image));
                button.setTarget(Some(&action));
                button.setAction(Some(sel!(togglePanel:)));
            }
            button.setToolTip(Some(&NSString::from_str("Mouse Keyboard")));
            Ok(Self {
                bar,
                item,
                _action: action,
            })
        }

        pub fn status_item(&self) -> Option<Retained<NSStatusItem>> {
            Some(self.item.clone())
        }
    }

    impl Drop for Tray {
        fn drop(&mut self) {
            self.bar.removeStatusItem(&self.item);
        }
    }
}
