//! Native capture, injection and clipboard formats for the ordinary desktop.

#[cfg(any(target_os = "windows", test))]
mod bitmap;
#[cfg(target_os = "windows")]
mod clipboard;
#[cfg(target_os = "windows")]
pub use clipboard::NativeClipboard;

#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "windows")]
pub use windows::NativeInput;
