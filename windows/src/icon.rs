//! Notification-area icon with the three states the macOS menu bar shows.

use crate::glyph::{render, Glyph};
use crate::registry;
use std::{ffi::c_void, io, mem::size_of, ptr};
use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::Gdi::{
        CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
        HBITMAP,
    },
    System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE},
    UI::{Shell::*, WindowsAndMessaging::*},
};

const PERSONALIZE: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";

const DARK_GLYPH: [u8; 3] = [17, 17, 17];
const LIGHT_GLYPH: [u8; 3] = [255, 255, 255];

/// Taskbar-aware glyph color, the closest Windows analogue of a macOS template image.
fn light_taskbar() -> bool {
    for (root, path) in [
        (HKEY_CURRENT_USER, PERSONALIZE),
        (
            HKEY_LOCAL_MACHINE,
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Themes",
        ),
    ] {
        if let Ok(Some(value)) = registry::read_dword(root, path, "AppsUseLightTheme") {
            return value != 0;
        }
    }
    true
}

fn icon_from_bitmap(pixels: &[u8], size: u32) -> io::Result<HICON> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size as i32,
            biHeight: -(size as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = ptr::null_mut();
    let color: HBITMAP = unsafe {
        CreateDIBSection(
            ptr::null_mut(),
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            ptr::null_mut(),
            0,
        )
    };
    if color.is_null() || bits.is_null() {
        return Err(io::Error::last_os_error());
    }
    unsafe { ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u8>(), pixels.len()) };
    // The color bitmap carries the alpha channel, so the mask only has to be empty.
    let mask_bytes = size.div_ceil(16) * 2 * size;
    let mask_bits = vec![0_u8; mask_bytes as usize];
    let mask: HBITMAP =
        unsafe { CreateBitmap(size as i32, size as i32, 1, 1, mask_bits.as_ptr().cast()) };
    if mask.is_null() {
        unsafe { DeleteObject(color) };
        return Err(io::Error::last_os_error());
    }
    let info = ICONINFO {
        fIcon: 1,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask,
        hbmColor: color,
    };
    let icon = unsafe { CreateIconIndirect(&info) };
    unsafe {
        DeleteObject(mask);
        DeleteObject(color);
    };
    if icon.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(icon)
    }
}

struct Glyphs {
    light: bool,
    icons: [HICON; 3],
}

impl Glyphs {
    fn load() -> io::Result<Self> {
        let light = light_taskbar();
        let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 256) as u32;
        let color = if light { DARK_GLYPH } else { LIGHT_GLYPH };
        let icons = [Glyph::Keyboard, Glyph::KeyboardFilled, Glyph::Attention]
            .map(|glyph| icon_from_bitmap(&render(glyph, size, color), size));
        match icons {
            [Ok(normal), Ok(enabled), Ok(attention)] => Ok(Self {
                light,
                icons: [normal, enabled, attention],
            }),
            _ => {
                for icon in icons.into_iter().flatten() {
                    unsafe { DestroyIcon(icon) };
                }
                Err(io::Error::last_os_error())
            }
        }
    }

    /// Index into `icons`: 0 idle, 1 sharing, 2 attention.
    fn icon(&self, state: usize) -> HICON {
        self.icons[state.min(2)]
    }
}

impl Drop for Glyphs {
    fn drop(&mut self) {
        for icon in self.icons {
            if !icon.is_null() {
                unsafe { DestroyIcon(icon) };
            }
        }
    }
}

pub struct Icon {
    data: NOTIFYICONDATAW,
    glyphs: Glyphs,
}

impl Icon {
    pub fn new(hwnd: HWND) -> io::Result<Self> {
        let glyphs = Glyphs::load()?;
        let data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: crate::desktop::TRAY_MESSAGE,
            hIcon: glyphs.icon(0),
            ..Default::default()
        };
        let mut icon = Self { data, glyphs };
        icon.register()?;
        Ok(icon)
    }

    pub fn register(&mut self) -> io::Result<()> {
        if unsafe { Shell_NotifyIconW(NIM_ADD, &self.data) } == 0 {
            return Err(io::Error::last_os_error());
        }
        self.data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        if unsafe { Shell_NotifyIconW(NIM_SETVERSION, &self.data) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn anchor(&self) -> windows_sys::Win32::Foundation::POINT {
        let mut rect = windows_sys::Win32::Foundation::RECT::default();
        let identity = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.data.hWnd,
            uID: self.data.uID,
            ..Default::default()
        };
        if unsafe { Shell_NotifyIconGetRect(&identity, &mut rect) } >= 0 {
            return windows_sys::Win32::Foundation::POINT {
                x: rect.left,
                y: rect.top,
            };
        }
        let mut point = windows_sys::Win32::Foundation::POINT::default();
        unsafe { GetCursorPos(&mut point) };
        point
    }

    /// Repaints after a light/dark switch so the glyph keeps its contrast.
    pub fn reload_theme(&mut self) -> io::Result<()> {
        if self.glyphs.light == light_taskbar() {
            return Ok(());
        }
        self.glyphs = Glyphs::load()?;
        self.data.hIcon = self.glyphs.icon(0);
        self.data.uFlags |= NIF_ICON;
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &self.data) };
        Ok(())
    }

    pub fn refresh(
        &mut self,
        snapshot: &mouse_keyboard_core::Snapshot,
        problem: bool,
    ) -> io::Result<()> {
        let attention = attention(snapshot, problem);
        let state = if attention {
            2
        } else if snapshot.sharing_enabled {
            1
        } else {
            0
        };
        let mut tip = [0_u16; 128];
        for (dest, unit) in tip[..127]
            .iter_mut()
            .zip(format!("Mouse Keyboard · {}", crate::menu::summary(snapshot)).encode_utf16())
        {
            *dest = unit;
        }
        let symbol = self.glyphs.icon(state);
        if self.data.hIcon != symbol || self.data.szTip != tip {
            self.data.hIcon = symbol;
            self.data.szTip = tip;
            if unsafe { Shell_NotifyIconW(NIM_MODIFY, &self.data) } == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

/// Same conditions the macOS status item treats as needing attention.
pub fn attention(snapshot: &mouse_keyboard_core::Snapshot, problem: bool) -> bool {
    problem
        || snapshot.error.is_some()
        || !snapshot.port_issues.is_empty()
        || matches!(
            snapshot.pairing,
            mouse_keyboard_core::Pairing::Compare { .. }
        )
        || matches!(
            snapshot.sharing_state,
            mouse_keyboard_core::SharingState::Failed(_)
        )
}

impl Drop for Icon {
    fn drop(&mut self) {
        unsafe { Shell_NotifyIconW(NIM_DELETE, &self.data) };
    }
}
