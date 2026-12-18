use super::{available, clipboard_bytes, sequence, Clipboard, Result};
use mouse_keyboard_core::clipboard::{FileDescription, FileSelection};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    os::windows::io::{AsRawHandle, FromRawHandle},
    ptr,
    sync::Arc,
};
use windows_sys::Wdk::{
    Foundation::OBJECT_ATTRIBUTES,
    Storage::FileSystem::{
        NtCreateFile, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_NO_RECALL,
        FILE_SYNCHRONOUS_IO_NONALERT,
    },
};
use windows_sys::Win32::{
    Foundation::{
        RtlNtStatusToDosError, INVALID_HANDLE_VALUE, OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE,
        UNICODE_STRING,
    },
    Storage::FileSystem::{
        CreateFileW, FileBasicInfo, FileRemoteProtocolInfo, GetDriveTypeW,
        GetFileInformationByHandle, GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_VIRTUAL,
        FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_REMOTE_PROTOCOL_INFO, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, OPEN_EXISTING, SYNCHRONIZE,
        VOLUME_NAME_GUID,
    },
    System::{DataExchange::GetClipboardData, Ole::CF_HDROP},
    UI::Shell::DragQueryFileW,
};

const MAX_FILES: usize = 128;
const MAX_PATH: usize = 32_767;
const INVALID_ATTRIBUTES: u32 = FILE_ATTRIBUTE_DEVICE
    | FILE_ATTRIBUTE_DIRECTORY
    | FILE_ATTRIBUTE_REPARSE_POINT
    | FILE_ATTRIBUTE_VIRTUAL
    | FILE_ATTRIBUTE_OFFLINE
    | FILE_ATTRIBUTE_RECALL_ON_OPEN
    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
const SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

pub(super) fn selection(
    owner: usize,
    expected: u64,
    drop_effect: u32,
) -> Result<Option<Arc<dyn FileSelection>>> {
    let paths = {
        let _clipboard = Clipboard::open(owner)?;
        if sequence() != expected || !available(CF_HDROP.into()) {
            return Ok(None);
        }
        if available(drop_effect) {
            // If this format is present, accept only a copy. In particular a
            // cut entry must never turn into a remote copy.
            let effect = clipboard_bytes(drop_effect, 256)
                .and_then(|data| data.first_chunk::<4>().copied())
                .map(u32::from_le_bytes);
            // Explorer may include link capability in an ordinary copy (5).
            // Do not accept link-only entries or any entry that includes MOVE.
            if !matches!(effect, Some(1 | 5)) {
                return Ok(None);
            }
        }
        let handle = unsafe { GetClipboardData(CF_HDROP.into()) };
        if handle.is_null() {
            return Ok(None);
        }
        let count = unsafe { DragQueryFileW(handle, u32::MAX, ptr::null_mut(), 0) } as usize;
        if !(1..=MAX_FILES).contains(&count) {
            return Ok(None);
        }
        let mut paths = Vec::with_capacity(count);
        for index in 0..count as u32 {
            let length = unsafe { DragQueryFileW(handle, index, ptr::null_mut(), 0) } as usize;
            if !(4..=MAX_PATH).contains(&length) {
                return Ok(None);
            }
            let mut path = vec![0u16; length + 1];
            let copied =
                unsafe { DragQueryFileW(handle, index, path.as_mut_ptr(), path.len() as u32) };
            if copied as usize != length {
                return Ok(None);
            }
            path.truncate(length);
            let Ok(path) = String::from_utf16(&path) else {
                return Ok(None);
            };
            paths.push(path);
        }
        paths
    };

    let mut files = SelectedFiles {
        descriptions: Vec::with_capacity(paths.len()),
        files: Vec::with_capacity(paths.len()),
    };
    let mut total = 0u64;
    for path in paths {
        let Some(path) = LocalPath::parse(&path) else {
            return Ok(None);
        };
        let Ok(file) = path.open() else {
            return Ok(None);
        };
        let Ok(identity) = Identity::read(&file) else {
            return Ok(None);
        };
        total = total.saturating_add(identity.length);
        if total > 1024 * 1024 * 1024 {
            return Ok(None);
        }
        files.descriptions.push(FileDescription {
            name: path.name.clone(),
            length: identity.length,
        });
        files.files.push((path, identity));
    }
    Ok((sequence() == expected).then(|| Arc::new(files) as Arc<dyn FileSelection>))
}

struct LocalPath {
    root: [u16; 4],
    relative: Vec<u16>,
    name: String,
}

impl LocalPath {
    fn parse(path: &str) -> Option<Self> {
        let path = path.strip_prefix(r"\\?\").unwrap_or(path);
        let bytes = path.as_bytes();
        if bytes.len() < 4 || !bytes[0].is_ascii_alphabetic() || bytes[1..3] != *b":\\" {
            return None;
        }
        let relative = &path[3..];
        if relative.contains(['/', ':', '\0'])
            || relative
                .split('\\')
                .any(|part| matches!(part, "" | "." | ".."))
        {
            return None;
        }
        Some(Self {
            root: [bytes[0] as u16, b':' as u16, b'\\' as u16, 0],
            relative: relative.encode_utf16().collect(),
            name: relative.rsplit('\\').next()?.to_owned(),
        })
    }

    fn open(&self) -> io::Result<File> {
        let drive_type = unsafe { GetDriveTypeW(self.root.as_ptr()) };
        // Win32 defines 2, 3, 5, 6 as removable, fixed, optical, and RAM disks.
        if !matches!(drive_type, 2 | 3 | 5 | 6) {
            return Err(io::Error::other("Clipboard source is not a local drive"));
        }
        let root = unsafe {
            CreateFileW(
                self.root.as_ptr(),
                FILE_TRAVERSE | FILE_READ_ATTRIBUTES,
                SHARE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                ptr::null_mut(),
            )
        };
        if root == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let root = unsafe { File::from_raw_handle(root) };
        let mut root_name = [0u16; 64];
        let length = unsafe {
            GetFinalPathNameByHandleW(
                root.as_raw_handle(),
                root_name.as_mut_ptr(),
                root_name.len() as u32,
                VOLUME_NAME_GUID,
            )
        } as usize;
        let is_volume_root = root_name.get(..length).is_some_and(|path| {
            let name = String::from_utf16_lossy(path);
            let root = name.strip_suffix('\\').unwrap_or(&name);
            root.starts_with(r"\\?\Volume{") && root.ends_with('}') && root.len() == 48
        });
        if !is_volume_root {
            return Err(io::Error::other(
                "Clipboard drive does not map to a local volume root",
            ));
        }
        let mut protocol = FILE_REMOTE_PROTOCOL_INFO::default();
        if unsafe {
            GetFileInformationByHandleEx(
                root.as_raw_handle(),
                FileRemoteProtocolInfo,
                (&mut protocol as *mut FILE_REMOTE_PROTOCOL_INFO).cast(),
                size_of::<FILE_REMOTE_PROTOCOL_INFO>() as u32,
            )
        } != 0
        {
            return Err(io::Error::other("Clipboard source is on a remote volume"));
        }

        // Resolve the entire name relative to the already-open drive. The
        // object manager rejects reparses in both intermediate and final parts.
        let mut relative = self.relative.clone();
        let length = (relative.len() * size_of::<u16>()) as u16;
        let mut name = UNICODE_STRING {
            Length: length,
            MaximumLength: length,
            Buffer: relative.as_mut_ptr(),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: root.as_raw_handle(),
            Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
            ObjectName: &mut name,
            ..Default::default()
        };
        let mut file = ptr::null_mut();
        let status = unsafe {
            NtCreateFile(
                &mut file,
                FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                &attributes,
                &mut Default::default(),
                ptr::null(),
                0,
                SHARE,
                FILE_OPEN,
                FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_NO_RECALL,
                ptr::null(),
                0,
            )
        };
        if status < 0 {
            let error = unsafe { RtlNtStatusToDosError(status) };
            return Err(io::Error::from_raw_os_error(error as i32));
        }
        Ok(unsafe { File::from_raw_handle(file) })
    }
}

#[derive(Eq, PartialEq)]
struct Identity {
    volume: u32,
    index: u64,
    length: u64,
    creation: i64,
    modified: i64,
    changed: i64,
}

impl Identity {
    fn read(file: &File) -> io::Result<Self> {
        let handle = file.as_raw_handle();
        let mut handle_info = BY_HANDLE_FILE_INFORMATION::default();
        let mut basic = FILE_BASIC_INFO::default();
        if unsafe { GetFileInformationByHandle(handle, &mut handle_info) } == 0
            || unsafe {
                GetFileInformationByHandleEx(
                    handle,
                    FileBasicInfo,
                    (&mut basic as *mut FILE_BASIC_INFO).cast(),
                    size_of::<FILE_BASIC_INFO>() as u32,
                )
            } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if (basic.FileAttributes | handle_info.dwFileAttributes) & INVALID_ATTRIBUTES != 0 {
            return Err(io::Error::other(
                "Clipboard source is not a regular local file",
            ));
        }
        Ok(Self {
            volume: handle_info.dwVolumeSerialNumber,
            index: u64::from(handle_info.nFileIndexHigh) << 32
                | u64::from(handle_info.nFileIndexLow),
            length: u64::from(handle_info.nFileSizeHigh) << 32
                | u64::from(handle_info.nFileSizeLow),
            creation: basic.CreationTime,
            modified: basic.LastWriteTime,
            changed: basic.ChangeTime,
        })
    }
}

struct SelectedFiles {
    descriptions: Vec<FileDescription>,
    files: Vec<(LocalPath, Identity)>,
}

impl FileSelection for SelectedFiles {
    fn descriptions(&self) -> &[FileDescription] {
        &self.descriptions
    }

    fn read(&self, index: usize, offset: u64, length: usize) -> std::result::Result<Vec<u8>, u8> {
        let (path, identity) = self.files.get(index).ok_or(2u8)?;
        if length > 256 * 1024
            || offset
                .checked_add(length as u64)
                .is_none_or(|end| end > identity.length)
        {
            return Err(2);
        }
        let mut file = path.open().map_err(|error| {
            if matches!(error.kind(), io::ErrorKind::NotFound) || error.raw_os_error() == Some(4395)
            {
                3u8
            } else {
                6u8
            }
        })?;
        if Identity::read(&file).as_ref().ok() != Some(identity) {
            return Err(3);
        }
        file.seek(SeekFrom::Start(offset)).map_err(|_| 6u8)?;
        let mut bytes = vec![0; length];
        file.read_exact(&mut bytes).map_err(|error| {
            if error.kind() == io::ErrorKind::UnexpectedEof {
                3u8
            } else {
                6u8
            }
        })?;
        // Check the open handle and the selected path. A path may have been
        // removed or replaced even while its original file handle was readable.
        if Identity::read(&file).as_ref().ok() != Some(identity)
            || path
                .open()
                .and_then(|current| Identity::read(&current))
                .as_ref()
                .ok()
                != Some(identity)
        {
            return Err(3);
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::LocalPath;

    #[test]
    fn only_drive_absolute_paths_with_plain_components_are_eligible() {
        let path = LocalPath::parse(r"\\?\C:\Users\照片.png").unwrap();
        assert_eq!(path.name, "照片.png");
        for path in [
            r"C:relative.txt",
            r"\\server\share\file",
            r"\\?\UNC\server\share\file",
            r"\\.\NUL",
            r"C:\one\..\two",
            r"C:\one\\two",
            r"C:\file.txt:$DATA",
        ] {
            assert!(LocalPath::parse(path).is_none(), "accepted {path}");
        }
    }
}
