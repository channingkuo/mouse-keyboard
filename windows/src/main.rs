#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

// The tray glyphs are pure geometry so their rasterizer is unit tested on every host.
// macOS only builds this crate to run those tests, so the Windows callers are absent.
#[cfg_attr(not(windows), allow(dead_code))]
mod glyph;

#[cfg(windows)]
mod clipboard_progress;
#[cfg(windows)]
mod desktop;
#[cfg(windows)]
mod editor;
#[cfg(any(windows, test))]
mod error_preview;
#[cfg(windows)]
mod icon;
#[cfg(windows)]
mod menu;
#[cfg(windows)]
mod permissions;
#[cfg(windows)]
mod registry;
#[cfg(windows)]
mod startup;

#[cfg(any(windows, test))]
mod update;

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    if update::entry()? {
        return Ok(());
    }
    desktop::run()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows only. On macOS use bash macos/build.sh");
}
