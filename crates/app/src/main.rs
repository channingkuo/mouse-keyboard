#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod desktop;
mod lifecycle;
#[cfg(target_os = "macos")]
mod menu_panel;
mod tray;
mod ui;
mod window;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    desktop::run()
}
