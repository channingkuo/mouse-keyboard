use super::{asset, hex, install, verify_file, version};
use crate::desktop::{t, wide};
use mouse_keyboard_core::Language;
use serde::Deserialize;
use std::{
    ffi::c_void,
    fs::{self, File},
    io::{self, Read, Write},
    path::PathBuf,
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
};
use tempfile::TempDir;
use windows_sys::Win32::{
    Foundation::HWND,
    Networking::WinHttp::*,
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::*},
};

const BASE: &str = "github.com/channingkuo/mouse-keyboard/releases";
const API: &str = "https://api.github.com/repos/channingkuo/mouse-keyboard/releases/latest";
pub const EVENT: u32 = WM_APP + 7;
pub const CANCEL: u32 = WM_APP + 8;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    body: Option<String>,
    assets: Vec<PublishedAsset>,
}

#[derive(Deserialize)]
struct PublishedAsset {
    name: String,
    size: u64,
    browser_download_url: String,
}

impl Release {
    fn url(&self, name: &str, size: Option<u64>) -> io::Result<String> {
        let expected = format!("https://{BASE}/download/{}/{name}", self.tag_name);
        let mut matches = self.assets.iter().filter(|asset| asset.name == name);
        let item = matches
            .next()
            .ok_or_else(|| io::Error::other(format!("Missing {name}")))?;
        if item.browser_download_url != expected
            || size.is_some_and(|size| size != item.size)
            || matches.next().is_some()
        {
            return Err(io::Error::other("Unexpected release asset"));
        }
        Ok(expected)
    }
}

struct Internet(*mut c_void);

impl Internet {
    fn new(handle: *mut c_void) -> io::Result<Self> {
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }
}

impl Drop for Internet {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

struct Response {
    request: Internet,
    _connection: Internet,
    _session: Internet,
}

impl Read for Response {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut received = 0;
        let success = unsafe {
            WinHttpReadData(
                self.request.0,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut received,
            )
        };
        if success == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(received as usize)
        }
    }
}

fn get(initial: &str) -> io::Result<Response> {
    let mut url = initial.to_owned();
    for _ in 0..5 {
        let (host, path) = url
            .strip_prefix("https://")
            .and_then(|url| url.split_once('/'))
            .filter(|(host, path)| {
                matches!(
                    *host,
                    "api.github.com"
                        | "github.com"
                        | "release-assets.githubusercontent.com"
                        | "objects.githubusercontent.com"
                ) && !path.contains(['\r', '\n', '\0', '#', '\\'])
            })
            .ok_or_else(|| io::Error::other("Unexpected GitHub redirect"))?;
        let session = unsafe {
            Internet::new(WinHttpOpen(
                wide("Mouse Keyboard Update").as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                ptr::null(),
                ptr::null(),
                0,
            ))?
        };
        let connection =
            unsafe { Internet::new(WinHttpConnect(session.0, wide(host).as_ptr(), 443, 0))? };
        let request = unsafe {
            Internet::new(WinHttpOpenRequest(
                connection.0,
                wide("GET").as_ptr(),
                wide(&format!("/{path}")).as_ptr(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                WINHTTP_FLAG_SECURE | WINHTTP_FLAG_ESCAPE_DISABLE,
            ))?
        };
        let policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
        let headers = wide("Accept: application/vnd.github+json\r\n");
        unsafe {
            if WinHttpSetTimeouts(request.0, 5000, 10000, 10000, 10000) == 0
                || WinHttpSetOption(
                    request.0,
                    WINHTTP_OPTION_REDIRECT_POLICY,
                    (&policy as *const u32).cast(),
                    4,
                ) == 0
                || WinHttpSendRequest(
                    request.0,
                    if host == "api.github.com" {
                        headers.as_ptr()
                    } else {
                        ptr::null()
                    },
                    if host == "api.github.com" {
                        u32::MAX
                    } else {
                        0
                    },
                    ptr::null(),
                    0,
                    0,
                    0,
                ) == 0
                || WinHttpReceiveResponse(request.0, ptr::null_mut()) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let mut status = 0u32;
            let mut size = 4;
            if WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                ptr::null(),
                (&mut status as *mut u32).cast(),
                &mut size,
                ptr::null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            match status {
                200 => {
                    return Ok(Response {
                        request,
                        _connection: connection,
                        _session: session,
                    })
                }
                301 | 302 | 303 | 307 | 308 => {
                    let mut target = [0u16; 8192];
                    let mut size = (target.len() * 2) as u32;
                    if WinHttpQueryHeaders(
                        request.0,
                        WINHTTP_QUERY_LOCATION,
                        ptr::null(),
                        target.as_mut_ptr().cast(),
                        &mut size,
                        ptr::null_mut(),
                    ) == 0
                    {
                        return Err(io::Error::last_os_error());
                    }
                    url = String::from_utf16(&target[..size as usize / 2])
                        .map_err(io::Error::other)?;
                }
                403 | 429 => {
                    return Err(io::Error::other(
                        "GitHub rate limit or access restriction. Try again later.",
                    ))
                }
                _ => return Err(io::Error::other(format!("GitHub HTTP {status}"))),
            }
        }
    }
    Err(io::Error::other("Too many GitHub redirects"))
}

fn bytes(url: &str, limit: u64) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    get(url)?.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(io::Error::other("GitHub response exceeds size limit"));
    }
    Ok(data)
}

pub struct Download {
    pub directory: TempDir,
    pub tag: String,
    pub installer: PathBuf,
}

pub enum Notice {
    Progress(u64, u64),
    Notes(String, String),
    Ready(Download),
    Current,
    Error(String),
}

pub struct Check {
    pub cancel: Arc<AtomicBool>,
    pub notices: mpsc::Receiver<Notice>,
    pub summary: Option<(String, String)>,
}

impl Check {
    pub fn start(hwnd: HWND) -> Self {
        let (sender, notices) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let window = hwnd as usize;
        thread::spawn(move || {
            let notify = |notice| {
                if sender.send(notice).is_ok() {
                    unsafe { PostMessageW(window as HWND, EVENT, 0, 0) };
                }
            };
            if let Err(error) = download(&worker_cancel, &notify) {
                notify(Notice::Error(error.to_string()));
            }
        });
        Self {
            cancel,
            notices,
            summary: None,
        }
    }
}

fn download(cancel: &AtomicBool, notify: &impl Fn(Notice)) -> io::Result<()> {
    let check_cancel = || {
        if cancel.load(Ordering::Relaxed) {
            Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled"))
        } else {
            Ok(())
        }
    };
    let key = hex::<32>(
        option_env!("MKB_UPDATE_PUBLIC_KEY")
            .filter(|key| !key.is_empty())
            .ok_or_else(|| {
                io::Error::other("Update verification key is unavailable in this build")
            })?,
    )?;
    let release: Release = serde_json::from_slice(&bytes(API, 1024 * 1024)?)?;
    check_cancel()?;
    let candidate = version(&release.tag_name)?;
    if release.draft
        || release.prerelease
        || !candidate.pre.is_empty()
        || release.tag_name
            != format!(
                "v{}.{}.{}",
                candidate.major, candidate.minor, candidate.patch
            )
    {
        return Err(io::Error::other("No valid stable release"));
    }
    if candidate
        .cmp_precedence(&version(env!("CARGO_PKG_VERSION"))?)
        .is_le()
    {
        notify(Notice::Current);
        return Ok(());
    }
    notify(Notice::Notes(
        release.tag_name.clone(),
        release.body.clone().unwrap_or_default(),
    ));
    let manifest = bytes(&release.url("update-manifest.json", None)?, 64 * 1024)?;
    check_cancel()?;
    let sig = bytes(&release.url("update-manifest.json.sig", Some(64))?, 64)?;
    let asset = asset(&manifest, &sig, &key, &release.tag_name)?;
    check_cancel()?;
    let directory = tempfile::Builder::new()
        .prefix("mouse-keyboard-update-")
        .tempdir()?;
    fs::write(directory.path().join("update-manifest.json"), manifest)?;
    fs::write(directory.path().join("update-manifest.json.sig"), sig)?;
    let installer = directory.path().join(&asset.name);
    let mut output = File::create_new(&installer)?;
    let installer_url = release.url(&asset.name, Some(asset.size))?;
    let mut response = get(&installer_url)?;
    let mut buffer = [0; 64 * 1024];
    let mut received = 0;
    let mut progress = u64::MAX;
    loop {
        check_cancel()?;
        let count = response.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        received += count as u64;
        if received > asset.size {
            return Err(io::Error::other("Installer exceeds declared size"));
        }
        output.write_all(&buffer[..count])?;
        let percent = received * 100 / asset.size;
        if percent != progress {
            progress = percent;
            notify(Notice::Progress(received, asset.size));
        }
    }
    drop(output);
    verify_file(File::open(&installer)?, &asset)?;
    check_cancel()?;
    let mut internet_zone = installer.as_os_str().to_os_string();
    internet_zone.push(":Zone.Identifier");
    fs::write(
        internet_zone,
        format!("[ZoneTransfer]\r\nZoneId=3\r\nHostUrl={installer_url}\r\n"),
    )?;
    notify(Notice::Ready(Download {
        directory,
        tag: release.tag_name,
        installer,
    }));
    Ok(())
}

pub fn confirm(
    hwnd: HWND,
    language: Language,
    summary: Option<&(String, String)>,
    update: Download,
) -> io::Result<bool> {
    let notes: String = summary
        .map(|(_, notes)| {
            notes
                .chars()
                .filter(|character| *character != '\0')
                .take(12_000)
                .collect()
        })
        .unwrap_or_default();
    if !crate::editor::confirm_update(
        hwnd,
        language,
        &update.tag,
        &notes.replace("\r\n", "\n").replace('\n', "\r\n"),
    )? {
        return Ok(false);
    }
    install::handoff(update)?;
    Ok(true)
}

pub fn message(hwnd: HWND, language: Language, message: &str, release_page: bool) {
    let body = if release_page {
        format!(
            "{message}\n\n{}",
            t(language, "打开发布页？", "Open the release page?")
        )
    } else {
        message.to_owned()
    };
    let flags = if release_page {
        MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING
    } else {
        MB_OK | MB_ICONINFORMATION
    };
    if unsafe {
        MessageBoxW(
            hwnd,
            wide(&body).as_ptr(),
            wide("Mouse Keyboard").as_ptr(),
            flags,
        )
    } == IDYES
    {
        unsafe {
            ShellExecuteW(
                hwnd,
                wide("open").as_ptr(),
                wide(&format!("https://{BASE}/latest")).as_ptr(),
                ptr::null(),
                ptr::null(),
                SW_SHOWNORMAL,
            );
        }
    }
}
