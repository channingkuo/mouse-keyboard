//! Win32 clipboard formats and ownership for the ordinary desktop.

mod ole_files;
mod source;

use crate::bitmap::{self, Bitmap};
use mouse_keyboard_core::clipboard::{
    valid_png_header, ClipboardItem, ClipboardPlatform, ClipboardProgress, FileSelection,
    RemoteFiles,
};
use std::{
    io,
    mem::size_of,
    ptr,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{GlobalFree, HGLOBAL, HWND},
    Graphics::Gdi::{
        GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BI_RGB, DIB_RGB_COLORS,
    },
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
            IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
        },
        Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE},
        Ole::{CF_BITMAP, CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT},
    },
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const MAX_TEXT: usize = 256 * 1024;
const MAX_PNG: usize = 32 * 1024 * 1024;
const MAX_DIB: usize = MAX_PNG + 1024 * 1024;
const MARKER: &[u8] = b"MouseKeyboard remote copy";

pub struct NativeClipboard {
    owner: usize,
    png: u32,
    marker: u32,
    file_contents: u32,
    file_descriptors: u32,
    drop_effect: u32,
    file_clipboard: Option<ole_files::Publisher>,
    last_write: AtomicU64,
    progress: Box<dyn Fn(Option<ClipboardProgress>) -> bool + Send + Sync>,
}

impl NativeClipboard {
    pub fn new(
        owner: usize,
        progress: impl Fn(Option<ClipboardProgress>) -> bool + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let marker = register("MouseKeyboard.ClipboardOrigin.v1")?;
        Ok(Self {
            owner,
            png: register("PNG")?,
            marker,
            file_contents: register("FileContents")?,
            file_descriptors: register("FileGroupDescriptorW")?,
            drop_effect: register("Preferred DropEffect")?,
            file_clipboard: ole_files::Publisher::start(marker).ok(),
            last_write: AtomicU64::new(u64::MAX),
            progress: Box::new(progress),
        })
    }

    fn ignores_remote_write(&self, expected: u64) -> bool {
        (self.last_write.load(Ordering::Acquire) == expected
            || self
                .file_clipboard
                .as_ref()
                .is_some_and(ole_files::Publisher::owns_files))
            && available(self.marker)
    }

    fn has_file_formats(&self) -> bool {
        available(CF_HDROP.into())
            || available(self.file_contents)
            || available(self.file_descriptors)
    }

    fn open_for_write(&self) -> io::Result<Clipboard> {
        for _ in 0..4 {
            match Clipboard::open(self.owner) {
                Ok(clipboard) => return Ok(clipboard),
                Err(error) if error.raw_os_error() == Some(5) => {
                    thread::sleep(Duration::from_millis(8));
                }
                Err(error) => return Err(error),
            }
        }
        Clipboard::open(self.owner)
    }

    fn read_dib(&self) -> Option<Bitmap> {
        for format in [CF_DIBV5, CF_DIB] {
            if let Some(bytes) = clipboard_bytes(format.into(), MAX_DIB) {
                if let Ok(bitmap) = bitmap::from_dib(&bytes) {
                    return Some(bitmap);
                }
            }
        }
        read_gdi_bitmap()
    }
}

impl ClipboardPlatform for NativeClipboard {
    fn version(&self) -> Result<u64> {
        Ok(sequence())
    }

    fn supports_files(&self) -> bool {
        self.file_clipboard.is_some()
    }

    fn owns_files(&self, expected: u64) -> bool {
        self.file_clipboard
            .as_ref()
            .is_some_and(ole_files::Publisher::owns_files)
            && available(self.marker)
            && sequence() == expected
    }

    fn read_files(&self, expected: u64) -> Result<Option<Arc<dyn FileSelection>>> {
        if self.ignores_remote_write(expected) || !available(CF_HDROP.into()) {
            return Ok(None);
        }
        source::selection(self.owner, expected, self.drop_effect)
    }

    fn write_files(&self, expected: u64, remote: Arc<RemoteFiles>) -> Result<Option<u64>> {
        let publisher = self
            .file_clipboard
            .as_ref()
            .ok_or("OLE clipboard unavailable")?;
        let version = publisher.publish(expected, remote)?;
        if let Some(version) = version {
            self.last_write.store(version, Ordering::Release);
        }
        Ok(version)
    }

    fn supports(&self, expected: u64) -> Result<bool> {
        Ok(sequence() == expected
            && !self.ignores_remote_write(expected)
            && !self.has_file_formats()
            && [
                CF_UNICODETEXT.into(),
                self.png,
                CF_DIBV5.into(),
                CF_DIB.into(),
                CF_BITMAP.into(),
            ]
            .into_iter()
            .any(available))
    }

    fn read(&self, expected: u64) -> Result<Option<ClipboardItem>> {
        let (text, png, bitmap) = {
            let _open = Clipboard::open(self.owner)?;
            if sequence() != expected
                || self.ignores_remote_write(expected)
                || self.has_file_formats()
            {
                return Ok(None);
            }
            let text = clipboard_bytes(CF_UNICODETEXT.into(), (MAX_TEXT + 1) * 2)
                .and_then(|raw| {
                    let words: Vec<_> = raw
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|bytes| u16::from_le_bytes(*bytes))
                        .take_while(|word| *word != 0)
                        .collect();
                    String::from_utf16(&words).ok()
                })
                .filter(|text| text.len() <= MAX_TEXT)
                .map(String::into_bytes)
                .unwrap_or_default();
            let png = clipboard_bytes(self.png, MAX_PNG)
                .and_then(|bytes| png_file_bytes(&bytes).map(|png| png.to_vec()));
            let bitmap = if png.is_none() { self.read_dib() } else { None };
            if sequence() != expected {
                return Ok(None);
            }
            (text, png, bitmap)
        };
        let png = match (png, bitmap) {
            (Some(png), _) if bitmap::from_png(&png).is_ok() => png,
            (Some(_), _) => {
                let bitmap = {
                    let _open = Clipboard::open(self.owner)?;
                    if sequence() != expected {
                        return Ok(None);
                    }
                    self.read_dib()
                };
                bitmap
                    .and_then(|value| bitmap::to_png(&value).ok())
                    .unwrap_or_default()
            }
            (_, Some(bitmap)) => bitmap::to_png(&bitmap).unwrap_or_default(),
            _ => Vec::new(),
        };
        if sequence() != expected || (text.is_empty() && png.is_empty()) {
            return Ok(None);
        }
        Ok(Some(ClipboardItem { text, png }))
    }

    fn write(&self, expected: u64, item: ClipboardItem) -> Result<Option<u64>> {
        self.write_if(expected, item, &|| true)
    }

    fn write_if(
        &self,
        expected: u64,
        item: ClipboardItem,
        permitted: &(dyn Fn() -> bool + Sync),
    ) -> Result<Option<u64>> {
        let mut formats = Vec::new();
        if !item.text.is_empty() {
            if item.text.len() > MAX_TEXT || item.text.contains(&0) {
                return Err("Unsupported clipboard text".into());
            }
            let text = std::str::from_utf8(&item.text)?;
            let unicode = text
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>();
            formats.push((CF_UNICODETEXT.into(), Memory::allocate(&unicode)?));
        }
        if !item.png.is_empty() {
            if !valid_png_header(&item.png) {
                return Err("Invalid clipboard PNG".into());
            }
            let bitmap = bitmap::from_png(&item.png)?;
            formats.push((self.png, Memory::allocate(&item.png)?));
            formats.push((CF_DIBV5.into(), Memory::allocate(&bitmap::to_dib(&bitmap))?));
        }
        if formats.is_empty() || !permitted() {
            return Ok(None);
        }
        let marker = Memory::allocate(MARKER)?;
        let _open = self.open_for_write()?;
        if sequence() != expected || !permitted() {
            return Ok(None);
        }
        if unsafe { EmptyClipboard() } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        let result = (|| -> io::Result<()> {
            marker.put(self.marker)?;
            for (format, data) in formats {
                data.put(format)?;
            }
            Ok(())
        })();
        let version = sequence();
        self.last_write.store(version, Ordering::Release);
        result?;
        Ok(Some(version))
    }

    fn progress(&self, progress: Option<ClipboardProgress>) -> bool {
        (self.progress)(progress)
    }
}

fn register(name: &str) -> io::Result<u32> {
    let name = name.encode_utf16().chain([0]).collect::<Vec<_>>();
    let format = unsafe { RegisterClipboardFormatW(name.as_ptr()) };
    if format == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(format)
    }
}

fn sequence() -> u64 {
    u64::from(unsafe { GetClipboardSequenceNumber() })
}

fn available(format: u32) -> bool {
    unsafe { IsClipboardFormatAvailable(format) != 0 }
}

fn clipboard_bytes(format: u32, limit: usize) -> Option<Vec<u8>> {
    if !available(format) {
        return None;
    }
    let data = unsafe { GetClipboardData(format) };
    if data.is_null() {
        return None;
    }
    let size = unsafe { GlobalSize(data) };
    if size == 0 || size > limit {
        return None;
    }
    let pointer = unsafe { GlobalLock(data) };
    if pointer.is_null() {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), size) }.to_vec();
    unsafe { GlobalUnlock(data) };
    Some(bytes)
}

// GlobalSize can include allocator padding. Preserve bytes only through IEND.
fn png_file_bytes(bytes: &[u8]) -> Option<&[u8]> {
    if !valid_png_header(bytes) {
        return None;
    }
    let mut offset = 8usize;
    while let Some(header) = bytes.get(offset..offset + 8) {
        let length = u32::from_be_bytes(header[..4].try_into().ok()?) as usize;
        let end = offset.checked_add(12)?.checked_add(length)?;
        if end > bytes.len() {
            return None;
        }
        if &header[4..8] == b"IEND" && length == 0 {
            return bytes.get(..end);
        }
        offset = end;
    }
    None
}

fn read_gdi_bitmap() -> Option<Bitmap> {
    if !available(CF_BITMAP.into()) {
        return None;
    }
    let handle = unsafe { GetClipboardData(CF_BITMAP.into()) };
    if handle.is_null() {
        return None;
    }
    let mut object = BITMAP::default();
    let read = unsafe {
        GetObjectW(
            handle,
            size_of::<BITMAP>() as i32,
            (&mut object as *mut BITMAP).cast(),
        )
    };
    if read != size_of::<BITMAP>() as i32 || object.bmWidth <= 0 || object.bmHeight <= 0 {
        return None;
    }
    let width = object.bmWidth as u32;
    let height = object.bmHeight as u32;
    let mut rgba = vec![0; bitmap::rgba_len(width, height).ok()?];
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = size_of_val(&info.bmiHeader) as u32;
    info.bmiHeader.biWidth = object.bmWidth;
    info.bmiHeader.biHeight = -object.bmHeight;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB;
    let dc = unsafe { GetDC(ptr::null_mut()) };
    if dc.is_null() {
        return None;
    }
    let rows = unsafe {
        let rows = GetDIBits(
            dc,
            handle,
            0,
            height,
            rgba.as_mut_ptr().cast(),
            &mut info,
            DIB_RGB_COLORS,
        );
        ReleaseDC(ptr::null_mut(), dc);
        rows
    };
    if rows != object.bmHeight {
        return None;
    }
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    Some(Bitmap {
        width,
        height,
        rgba,
    })
}

struct Clipboard;

impl Clipboard {
    fn open(owner: usize) -> io::Result<Self> {
        if unsafe { OpenClipboard(owner as HWND) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self)
        }
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

struct Memory(HGLOBAL);

impl Memory {
    fn allocate(bytes: &[u8]) -> io::Result<Self> {
        unsafe {
            let raw = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let owner = Self(raw);
            let pointer = GlobalLock(raw);
            if pointer.is_null() {
                return Err(io::Error::last_os_error());
            }
            ptr::copy_nonoverlapping(bytes.as_ptr(), pointer.cast(), bytes.len());
            GlobalUnlock(raw);
            Ok(owner)
        }
    }

    fn put(mut self, format: u32) -> io::Result<()> {
        if unsafe { SetClipboardData(format, self.0) }.is_null() {
            return Err(io::Error::last_os_error());
        }
        self.0 = ptr::null_mut();
        Ok(())
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { GlobalFree(self.0) };
        }
    }
}
