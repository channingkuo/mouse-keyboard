//! Native capture and injection for the ordinary desktop.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "macos")]
pub use macos::NativeInput;
#[cfg(target_os = "windows")]
pub use windows::NativeInput;
