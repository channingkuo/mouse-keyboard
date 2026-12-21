use super::{asset, client::Download, hex, transaction, verify_file, version};
use crate::desktop::wide;
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
    },
    path::{Path, PathBuf},
    process::{self, Child, Command},
    ptr, thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, HANDLE, WAIT_OBJECT_0},
    System::{
        Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE},
        Registry::*,
        Threading::{
            GetExitCodeProcess, OpenProcess, WaitForSingleObject, INFINITE, PROCESS_SYNCHRONIZE,
        },
    },
    UI::{
        Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW},
        WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK, SW_SHOWNORMAL},
    },
};

const KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\MouseKeyboard";
const EXE: &str = "mouse-keyboard.exe";
const HELPER: &str = "update-helper.exe";

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn wait_for_exit(pid: u32) -> io::Result<()> {
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            Ok(())
        } else {
            Err(error)
        };
    }
    let handle = Handle(handle);
    if unsafe { WaitForSingleObject(handle.0, 30_000) } == WAIT_OBJECT_0 {
        Ok(())
    } else {
        Err(io::Error::other("The previous process did not exit"))
    }
}

fn registered_install(executable: &Path) -> io::Result<()> {
    let mut data = [0u16; 32768];
    let mut size = (data.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(KEY).as_ptr(),
            wide("DisplayIcon").as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != 0 {
        return Err(io::Error::other(
            "Run updates from an installed copy of Mouse Keyboard",
        ));
    }
    let registered = PathBuf::from(OsString::from_wide(&data[..size as usize / 2 - 1]));
    if registered.canonicalize()? != executable.canonicalize()? {
        return Err(io::Error::other(
            "The registered installation does not match this application",
        ));
    }
    Ok(())
}

fn record_version(version: &str) -> io::Result<()> {
    let value = wide(version);
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            wide(KEY).as_ptr(),
            wide("DisplayVersion").as_ptr(),
            REG_SZ,
            value.as_ptr().cast(),
            (value.len() * 2) as u32,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

pub(super) fn handoff(update: Download) -> io::Result<()> {
    let executable = std::env::current_exe()?;
    registered_install(&executable)?;
    let directory = update.directory.path();
    let helper = directory.join(HELPER);
    fs::copy(&executable, &helper)?;
    Command::new(&helper)
        .arg("--apply-update")
        .arg(process::id().to_string())
        .arg(&executable)
        .arg(&update.installer)
        .arg(&update.tag)
        .spawn()?;
    let _ = update.directory.keep();
    Ok(())
}

fn ready_path(directory: &Path, tag: &str) -> PathBuf {
    directory.join(format!("ready-{tag}"))
}

pub fn ready() {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() != 5 || args[1] != "--update-ready" {
        return;
    }
    let directory = Path::new(&args[2]);
    if !download_directory(directory) {
        return;
    }
    let tag = format!("v{}", env!("CARGO_PKG_VERSION"));
    if args[3] != tag.as_str() {
        return;
    }
    let path = ready_path(directory, &tag);
    if let Ok(mut file) = File::create_new(path) {
        let _ = file.write_all(tag.as_bytes());
    }
    cleanup_after_helper(directory, &args[4]);
}

fn download_directory(directory: &Path) -> bool {
    directory
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("mouse-keyboard-update-"))
        && directory
            .parent()
            .and_then(|parent| parent.canonicalize().ok())
            .zip(std::env::temp_dir().canonicalize().ok())
            .is_some_and(|(actual, expected)| actual == expected)
        && directory
            .symlink_metadata()
            .is_ok_and(|data| data.is_dir() && !data.file_type().is_symlink())
        && directory.join(HELPER).is_file()
}

fn cleanup_after_helper(directory: &Path, pid: &std::ffi::OsStr) {
    let Some(pid) = pid.to_str().and_then(|pid| pid.parse::<u32>().ok()) else {
        return;
    };
    let directory = directory.to_owned();
    if !download_directory(&directory) {
        return;
    }
    thread::spawn(move || {
        if wait_for_exit(pid).is_ok() {
            for name in [HELPER, "update-manifest.json", "update-manifest.json.sig"] {
                let _ = fs::remove_file(directory.join(name));
            }
            let _ = fs::remove_dir(directory);
        }
    });
}

fn await_ready(child: &mut Child, marker: &Path, tag: &str) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if child.try_wait()?.is_some() {
            return Err(io::Error::other(
                "The new application exited during startup",
            ));
        }
        if fs::read_to_string(marker).is_ok_and(|value| value == tag) {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(75));
    }
    Err(io::Error::other(
        "The new application did not finish starting",
    ))
}

fn stage_installer(installer: &Path, directory: &Path) -> io::Result<()> {
    // NSIS /D is last and consumes the unquoted remainder of the command line.
    let mut destination = OsString::from("/S /STAGEUPDATE /D=");
    destination.push(directory);
    let parameters: Vec<_> = destination.encode_wide().chain([0]).collect();
    let executable: Vec<_> = installer.as_os_str().encode_wide().chain([0]).collect();
    let verb = wide("open");
    let mut operation = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: verb.as_ptr(),
        lpFile: executable.as_ptr(),
        lpParameters: parameters.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    let initialized = unsafe {
        CoInitializeEx(
            ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    if initialized < 0 {
        return Err(io::Error::other(format!(
            "Cannot initialize the Windows shell ({initialized:#x})"
        )));
    }
    let launched = unsafe { ShellExecuteExW(&mut operation) };
    let error = (launched == 0).then(io::Error::last_os_error);
    unsafe { CoUninitialize() };
    if let Some(error) = error {
        return Err(error);
    }
    if operation.hProcess.is_null() {
        return Err(io::Error::other(
            "Windows did not return an installer process",
        ));
    }
    let process = Handle(operation.hProcess);
    let mut code = 0;
    if unsafe { WaitForSingleObject(process.0, INFINITE) } != WAIT_OBJECT_0
        || unsafe { GetExitCodeProcess(process.0, &mut code) } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if code != 0 {
        return Err(io::Error::other(format!(
            "The update installer exited with {code}"
        )));
    }
    Ok(())
}

fn apply(
    executable: &Path,
    installer: &Path,
    tag: &str,
    directory: &Path,
    restart_old: &mut bool,
) -> io::Result<()> {
    registered_install(executable)?;
    *restart_old = true;
    let key = hex::<32>(option_env!("MKB_UPDATE_PUBLIC_KEY").unwrap_or(""))?;
    let version = version(tag)?;
    if !version.pre.is_empty()
        || tag != format!("v{version}")
        || version
            .cmp_precedence(&super::version(env!("CARGO_PKG_VERSION"))?)
            .is_le()
    {
        return Err(io::Error::other("Unexpected update version"));
    }
    let signed = asset(
        &fs::read(directory.join("update-manifest.json"))?,
        &fs::read(directory.join("update-manifest.json.sig"))?,
        &key,
        tag,
    )?;
    if installer != directory.join(&signed.name) {
        return Err(io::Error::other("Unexpected installer path"));
    }
    // Permit reads by the installer while preventing changes between verification and launch.
    let locked = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(installer)?;
    verify_file(&locked, &signed)?;
    let target = executable
        .parent()
        .ok_or_else(|| io::Error::other("Missing install directory"))?;
    let work = tempfile::Builder::new()
        .prefix(".mouse-keyboard-update-")
        .tempdir_in(target)?;
    let staged = work.path().join("staged");
    fs::create_dir(&staged)?;
    stage_installer(installer, &staged)?;
    drop(locked);
    let backup = work.path().join("backup");
    let marker = ready_path(directory, tag);
    let result = transaction::replace(target, &staged, &backup, || {
        let mut child = Command::new(executable)
            .arg("--update-ready")
            .arg(directory)
            .arg(tag)
            .arg(process::id().to_string())
            .spawn()?;
        let result = await_ready(&mut child, &marker, tag)
            .and_then(|()| record_version(&version.to_string()));
        if result.is_err() {
            let _ = child.kill();
            child.wait()?;
        }
        result
    });
    let _ = fs::remove_file(marker);
    if result.is_err() && backup.exists() {
        *restart_old = false;
        let _ = work.keep();
    }
    result
}

pub fn entry() -> io::Result<bool> {
    let args: Vec<_> = std::env::args_os().collect();
    if args.get(1).is_some_and(|arg| arg == "--update-cleanup") && args.len() == 4 {
        cleanup_after_helper(Path::new(&args[2]), &args[3]);
        return Ok(false);
    }
    if args.get(1).is_none_or(|arg| arg != "--apply-update") {
        return Ok(false);
    }
    let [_, _, parent, exe, installer, tag] = args.as_slice() else {
        return Err(io::Error::other("Invalid updater arguments"));
    };
    let executable = Path::new(exe);
    let installer = Path::new(installer);
    let tag = tag
        .to_str()
        .ok_or_else(|| io::Error::other("Invalid release tag"))?;
    let helper = std::env::current_exe()?;
    let directory = helper
        .parent()
        .ok_or_else(|| io::Error::other("Missing update directory"))?;
    let pid = parent
        .to_str()
        .and_then(|pid| pid.parse().ok())
        .ok_or_else(|| io::Error::other("Invalid application process"))?;
    if !download_directory(directory)
        || helper.file_name().is_none_or(|name| name != HELPER)
        || executable.file_name().is_none_or(|name| name != EXE)
    {
        return Err(io::Error::other("Invalid updater location"));
    }
    let stopped = wait_for_exit(pid);
    let result = match stopped {
        Ok(()) => {
            let mut restart_old = false;
            let result = apply(executable, installer, tag, directory, &mut restart_old);
            if result.is_err() && restart_old {
                let _ = Command::new(executable)
                    .arg("--update-cleanup")
                    .arg(directory)
                    .arg(process::id().to_string())
                    .spawn();
            }
            result
        }
        Err(error) => Err(error),
    };
    if installer.parent() == Some(directory)
        && installer.file_name().is_some_and(|name| name != HELPER)
    {
        let _ = fs::remove_file(installer);
    }
    if let Err(error) = result {
        unsafe {
            MessageBoxW(
                ptr::null_mut(),
                wide(&format!("更新失败 / Update failed\n\n{error}")).as_ptr(),
                wide("Mouse Keyboard").as_ptr(),
                MB_OK | MB_ICONERROR,
            )
        };
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exited_candidate_does_not_satisfy_startup() {
        let temp = tempfile::tempdir().unwrap();
        let mut child = Command::new("cmd.exe")
            .args(["/C", "exit", "/B", "8"])
            .spawn()
            .unwrap();
        let error = await_ready(&mut child, &temp.path().join("ready"), "v0.5.3").unwrap_err();
        assert!(error.to_string().contains("exited during startup"));
    }
}
