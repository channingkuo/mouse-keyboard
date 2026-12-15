use std::{ffi::OsString, io, mem::size_of_val, os::windows::ffi::OsStrExt, ptr};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::*,
};

const KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const NAME: &str = "MouseKeyboard";

fn open(access: REG_SAM_FLAGS) -> io::Result<Option<Key>> {
    let mut handle = ptr::null_mut();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            crate::desktop::wide(KEY).as_ptr(),
            0,
            access,
            &mut handle,
        )
    };
    match status {
        ERROR_SUCCESS => Ok(Some(Key(handle))),
        ERROR_FILE_NOT_FOUND => Ok(None),
        error => Err(io::Error::from_raw_os_error(error as i32)),
    }
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

fn command() -> io::Result<Vec<u16>> {
    let executable = std::env::current_exe()?;
    let mut command = OsString::from("\"");
    command.push(executable);
    command.push("\"");
    Ok(command.encode_wide().chain([0]).collect())
}

pub fn enabled() -> io::Result<bool> {
    let Some(key) = open(KEY_QUERY_VALUE)? else {
        return Ok(false);
    };
    let command = command()?;
    let mut actual = vec![0_u16; command.len()];
    let mut bytes = size_of_val(actual.as_slice()) as u32;
    let mut kind = 0;
    let result = unsafe {
        RegQueryValueExW(
            key.0,
            crate::desktop::wide(NAME).as_ptr(),
            ptr::null(),
            &mut kind,
            actual.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    match result {
        ERROR_SUCCESS => Ok(kind == REG_SZ && actual == command),
        ERROR_FILE_NOT_FOUND | windows_sys::Win32::Foundation::ERROR_MORE_DATA => Ok(false),
        error => Err(io::Error::from_raw_os_error(error as i32)),
    }
}

pub fn set(enabled: bool) -> io::Result<()> {
    let key = open(KEY_SET_VALUE)?.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, KEY))?;
    let name = crate::desktop::wide(NAME);
    let status = if enabled {
        let command = command()?;
        unsafe {
            RegSetValueExW(
                key.0,
                name.as_ptr(),
                0,
                REG_SZ,
                command.as_ptr().cast(),
                size_of_val(command.as_slice()) as u32,
            )
        }
    } else {
        unsafe { RegDeleteValueW(key.0, name.as_ptr()) }
    };
    match status {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND if !enabled => Ok(()),
        ERROR_SUCCESS => Ok(()),
        error => Err(io::Error::from_raw_os_error(error as i32)),
    }
}
