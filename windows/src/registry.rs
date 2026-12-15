//! Registry value reads shared by the tray icon and the permission status.

use std::{io, mem::size_of, ptr};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::{RegGetValueW, HKEY, RRF_RT_REG_DWORD},
};

/// Reads a `REG_DWORD` value, returning `None` when the value or key is absent.
pub fn read_dword(root: HKEY, path: &str, name: &str) -> io::Result<Option<u32>> {
    let path = crate::desktop::wide(path);
    let name = crate::desktop::wide(name);
    let mut value = 0_u32;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            root,
            path.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            ptr::null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    match status {
        ERROR_SUCCESS if size == size_of::<u32>() as u32 => Ok(Some(value)),
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(None),
        error => Err(io::Error::from_raw_os_error(error as i32)),
    }
}
