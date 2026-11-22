// Keep initialization and future tray launches free of a Windows console.
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

#[cfg(test)]
mod lifecycle;

fn main() {
    // The tray/egui lifecycle is the next milestone, not part of initialization.
    eprintln!(
        "mouse-keyboard: project initialized; sharing and configuration UI are not implemented."
    );
}
