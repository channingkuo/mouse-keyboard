//! Windows equivalent of the macOS `System permissions` submenu.
//!
//! macOS gates capture and injection behind Accessibility and Input Monitoring. Windows
//! needs no per-application grant, so the same submenu reports whether the Windows
//! Defender Firewall is on and opens its settings page, mirroring the macOS rows that
//! show a state and open System Settings.

use crate::desktop::{t, wide};
use crate::registry;
use std::{io, ptr};
use windows_sys::Win32::{
    Foundation::HWND,
    System::Registry::HKEY_LOCAL_MACHINE,
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
};

const POLICY: &str =
    "SYSTEM\\CurrentControlSet\\Services\\SharedAccess\\Parameters\\FirewallPolicy";
const PROFILES: [&str; 3] = ["DomainProfile", "StandardProfile", "PublicProfile"];

/// True unless a firewall profile is explicitly disabled. Unreadable profiles keep the
/// Windows default, which is enabled.
pub fn firewall_enabled() -> bool {
    PROFILES.iter().all(|profile| {
        !matches!(
            registry::read_dword(
                HKEY_LOCAL_MACHINE,
                &format!("{POLICY}\\{profile}"),
                "EnableFirewall",
            ),
            Ok(Some(0))
        )
    })
}

pub fn open(hwnd: HWND, language: mouse_keyboard_core::Language) -> io::Result<()> {
    let status = unsafe {
        ShellExecuteW(
            hwnd,
            wide("open").as_ptr(),
            wide("control.exe").as_ptr(),
            wide("/name Microsoft.WindowsFirewall").as_ptr(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    if status <= 32 {
        return Err(io::Error::other(t(
            language,
            "无法打开 Windows 防火墙",
            "Could not open Windows Firewall",
        )));
    }
    Ok(())
}
