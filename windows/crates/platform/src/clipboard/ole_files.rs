//! Lazy Shell clipboard formats served by a dedicated OLE STA.

#![allow(non_snake_case)]

use super::{register, sequence, Memory, Result, MARKER};
use mouse_keyboard_core::clipboard::{
    FileDescription, FileRequestWait, RemoteFile, RemoteFileBatch, RemoteFiles, MAX_FILE_READ,
};
use std::{
    cell::{Cell, OnceCell, RefCell},
    ffi::c_void,
    mem::ManuallyDrop,
    ptr,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc, Arc,
    },
    thread,
    time::Duration,
};
use windows::{
    core::{implement, Interface, HRESULT, PWSTR},
    Win32::{
        Foundation::{
            BOOL, DATA_S_SAMEFORMATETC, DV_E_DVASPECT, DV_E_FORMATETC, DV_E_LINDEX, DV_E_TYMED,
            E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HANDLE, HGLOBAL, OLE_E_ADVISENOTSUPPORTED,
            STG_E_ACCESSDENIED, STG_E_INUSE, STG_E_INVALIDFUNCTION, STG_E_INVALIDPOINTER,
            STG_E_MEDIUMFULL, STG_E_READFAULT, STG_E_REVERTED, S_FALSE, S_OK,
        },
        System::{
            Com::{
                CoTaskMemAlloc, CoWaitForMultipleHandles, IAdviseSink, IBindCtx, IDataObject,
                IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, ISequentialStream_Impl, IStream,
                IStream_Impl, COWAIT_DISPATCH_CALLS, DATADIR_GET, DVASPECT_CONTENT, FORMATETC,
                LOCKTYPE, STATFLAG, STATFLAG_NONAME, STATSTG, STGC, STGMEDIUM, STGMEDIUM_0,
                STGM_READ, STGTY_STREAM, STREAM_SEEK, STREAM_SEEK_CUR, STREAM_SEEK_END,
                STREAM_SEEK_SET, TYMED_HGLOBAL, TYMED_ISTREAM,
            },
            Ole::{OleInitialize, OleSetClipboard, OleUninitialize},
        },
        UI::Shell::{
            IDataObjectAsyncCapability, IDataObjectAsyncCapability_Impl, SHCreateStdEnumFmtEtc,
            FD_ATTRIBUTES, FD_FILESIZE, FD_PROGRESSUI, FD_UNICODE, FILEDESCRIPTORW,
        },
    },
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_CANCELLED},
    Globalization::{CompareStringOrdinal, CSTR_EQUAL},
    System::{
        DataExchange::GetClipboardOwner,
        Ole::OleIsCurrentClipboard,
        Threading::{CreateEventW, GetCurrentThreadId, SetEvent},
    },
    UI::WindowsAndMessaging::{
        DispatchMessageW, GetWindowThreadProcessId, MsgWaitForMultipleObjectsEx, PeekMessageW,
        TranslateMessage, MSG, MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT, WM_QUIT,
    },
};

const PUBLISH_TIMEOUT: Duration = Duration::from_secs(2);
type WinResult<T> = windows::core::Result<T>;

pub(super) struct Publisher {
    commands: mpsc::SyncSender<Publish>,
    owner: Arc<AtomicUsize>,
}

struct Publish {
    expected: u64,
    remote: Arc<RemoteFiles>,
    alive: Arc<AtomicBool>,
    reply: mpsc::SyncSender<Result<Option<u64>>>,
}

impl Publisher {
    pub(super) fn start(marker: u32) -> Result<Self> {
        let formats = Formats {
            descriptor: register("FileGroupDescriptorW")? as u16,
            contents: register("FileContents")? as u16,
            effect: register("Preferred DropEffect")? as u16,
            marker: marker as u16,
        };
        let (commands, incoming) = mpsc::sync_channel::<Publish>(4);
        let (ready, started) = mpsc::sync_channel(1);
        let owner = Arc::new(AtomicUsize::new(0));
        let clipboard_owner = owner.clone();
        thread::Builder::new()
            .name("clipboard-files-ole".into())
            .spawn(move || {
                let apartment = unsafe { OleInitialize(None) };
                let initialized = apartment.is_ok();
                if ready.send(apartment).is_err() {
                    if initialized {
                        unsafe { OleUninitialize() };
                    }
                    return;
                }
                if initialized {
                    serve(formats, incoming, &clipboard_owner);
                    unsafe { OleUninitialize() };
                }
            })?;
        started.recv_timeout(PUBLISH_TIMEOUT)??;
        Ok(Self { commands, owner })
    }

    pub(super) fn owns_files(&self) -> bool {
        let owner = self.owner.load(Ordering::Acquire);
        owner != 0 && unsafe { GetClipboardOwner() } as usize == owner
    }

    pub(super) fn publish(&self, expected: u64, remote: Arc<RemoteFiles>) -> Result<Option<u64>> {
        let (reply, answer) = mpsc::sync_channel(1);
        let alive = Arc::new(AtomicBool::new(true));
        self.commands.try_send(Publish {
            expected,
            remote,
            alive: alive.clone(),
            reply,
        })?;
        let result = answer.recv_timeout(PUBLISH_TIMEOUT);
        alive.store(false, Ordering::Release);
        result?
    }
}

fn serve(formats: Formats, commands: mpsc::Receiver<Publish>, owner: &AtomicUsize) {
    let mut own: Option<(IDataObject, Arc<RemoteFiles>)> = None;
    loop {
        unsafe {
            MsgWaitForMultipleObjectsEx(0, ptr::null(), 50, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
        let mut message = MSG::default();
        let mut quit = false;
        while unsafe { PeekMessageW(&mut message, ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            if message.message == WM_QUIT {
                quit = true;
                break;
            }
            unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        if quit {
            break;
        }
        // Check the queue between message-pump cycles and discard stale work
        // before doing any operation on the ordinary desktop clipboard.
        match commands.try_recv() {
            Ok(Publish {
                expected,
                remote,
                alive,
                reply,
            }) => {
                let result = if sequence() == expected
                    && remote.authorized()
                    && alive.load(Ordering::Acquire)
                {
                    let object = IDataObject::from(FileDataObject {
                        formats,
                        remote: remote.clone(),
                        described: OnceCell::new(),
                        async_mode: Cell::new(true),
                        operation: RefCell::new(None),
                    });
                    unsafe { OleSetClipboard(&object) }
                        .map(|()| {
                            let version = sequence();
                            let hwnd = unsafe { GetClipboardOwner() };
                            let ours = !hwnd.is_null()
                                && unsafe {
                                    GetWindowThreadProcessId(hwnd, ptr::null_mut())
                                        == GetCurrentThreadId()
                                };
                            let held = ownership(&object) == S_OK;
                            let valid =
                                held && remote.authorized() && alive.load(Ordering::Acquire);
                            owner.store(
                                if held && ours { hwnd as usize } else { 0 },
                                Ordering::Release,
                            );
                            if valid || !clear_current(&object) {
                                own = Some((object, remote));
                            } else {
                                own = None;
                                owner.store(0, Ordering::Release);
                            }
                            valid.then_some(version)
                        })
                        .map_err(Into::into)
                } else {
                    Ok(None)
                };
                let _ = reply.send(result);
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => break,
        }
        if let Some((object, remote)) = &own {
            let status = ownership(object);
            if status == S_FALSE
                || (status == S_OK && !remote.authorized() && clear_current(object))
            {
                own = None;
                owner.store(0, Ordering::Release);
            }
        }
    }
    owner.store(0, Ordering::Release);
    if let Some((object, _)) = &own {
        clear_current(object);
    }
}

fn ownership(object: &IDataObject) -> HRESULT {
    // The generated Windows wrapper treats S_FALSE as success. For clipboard
    // ownership the successful HRESULT must specifically be S_OK.
    unsafe { HRESULT(OleIsCurrentClipboard(object.as_raw())) }
}

fn clear_current(object: &IDataObject) -> bool {
    let status = ownership(object);
    status == S_FALSE
        || (status == S_OK && unsafe { OleSetClipboard(None::<&IDataObject>) }.is_ok())
}

#[derive(Clone, Copy)]
struct Formats {
    descriptor: u16,
    contents: u16,
    effect: u16,
    marker: u16,
}

impl Formats {
    fn enumerated(self) -> [FORMATETC; 4] {
        let format = |cfFormat, lindex, tymed| FORMATETC {
            cfFormat,
            ptd: ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex,
            tymed,
        };
        [
            format(self.descriptor, -1, TYMED_HGLOBAL.0 as u32),
            format(self.contents, 0, TYMED_ISTREAM.0 as u32),
            format(self.effect, -1, TYMED_HGLOBAL.0 as u32),
            format(self.marker, -1, TYMED_HGLOBAL.0 as u32),
        ]
    }

    fn query(self, format: &FORMATETC) -> HRESULT {
        if format.dwAspect != DVASPECT_CONTENT.0 {
            return DV_E_DVASPECT;
        }
        let wanted = if format.cfFormat == self.contents {
            if !(-1..128).contains(&format.lindex) {
                return DV_E_LINDEX;
            }
            TYMED_ISTREAM
        } else {
            if ![self.descriptor, self.effect, self.marker].contains(&format.cfFormat) {
                return DV_E_FORMATETC;
            }
            if format.lindex != -1 {
                return DV_E_LINDEX;
            }
            TYMED_HGLOBAL
        };
        if format.tymed & wanted.0 as u32 == 0 {
            return DV_E_TYMED;
        }
        S_OK
    }
}

#[implement(IDataObject, IDataObjectAsyncCapability)]
struct FileDataObject {
    formats: Formats,
    remote: Arc<RemoteFiles>,
    described: OnceCell<Arc<[FileDescription]>>,
    async_mode: Cell<bool>,
    operation: RefCell<Option<Arc<RemoteFileBatch>>>,
}

impl IDataObjectAsyncCapability_Impl for FileDataObject_Impl {
    fn SetAsyncMode(&self, enabled: BOOL) -> WinResult<()> {
        self.async_mode.set(enabled.as_bool());
        Ok(())
    }

    fn GetAsyncMode(&self) -> WinResult<BOOL> {
        Ok(self.async_mode.get().into())
    }

    fn StartOperation(&self, _: Option<&IBindCtx>) -> WinResult<()> {
        let mut operation = self.operation.borrow_mut();
        if operation.is_some() {
            return Err(STG_E_INUSE.into());
        }
        *operation = Some(self.remote.batch());
        Ok(())
    }

    fn InOperation(&self) -> WinResult<BOOL> {
        Ok(self.operation.borrow().is_some().into())
    }

    fn EndOperation(&self, result: HRESULT, _: Option<&IBindCtx>, _: u32) -> WinResult<()> {
        if let Some(batch) = self.operation.borrow_mut().take() {
            if result.is_err() {
                batch.cancel();
            }
        }
        Ok(())
    }
}

impl FileDataObject {
    fn descriptions(
        &self,
        batch: &RemoteFileBatch,
        refresh: bool,
    ) -> WinResult<&[FileDescription]> {
        if let Some(files) = self.described.get() {
            if refresh {
                let event = ReplyEvent::new()?;
                batch
                    .describe(true, Some(&event))
                    .map_err(|_| self.read_error(batch))?;
            }
            return Ok(files);
        }
        let event = ReplyEvent::new()?;
        let files = batch
            .describe(false, Some(&event))
            .map_err(|_| self.read_error(batch))?;
        let names: Vec<_> = files
            .iter()
            .map(|file| file.name.encode_utf16().collect::<Vec<_>>())
            .collect();
        for (index, name) in names.iter().enumerate() {
            if names[..index].iter().any(|other| unsafe {
                CompareStringOrdinal(
                    name.as_ptr(),
                    name.len() as i32,
                    other.as_ptr(),
                    other.len() as i32,
                    1,
                ) == CSTR_EQUAL
            }) {
                return Err(STG_E_READFAULT.into());
            }
        }
        let _ = self.described.set(files);
        Ok(self.described.get().ok_or(STG_E_READFAULT)?)
    }
    fn read_error(&self, batch: &RemoteFileBatch) -> HRESULT {
        batch_error(batch, &self.remote)
    }
}

impl IDataObject_Impl for FileDataObject_Impl {
    fn GetData(&self, format: *const FORMATETC) -> WinResult<STGMEDIUM> {
        let format = unsafe { format.as_ref() }.ok_or(E_POINTER)?;
        self.formats.query(format).ok()?;
        if !self.remote.authorized() {
            return Err(STG_E_REVERTED.into());
        }
        // Do not hold the RefCell borrow while pumping COM calls.
        let operation = self.operation.borrow().clone();
        if format.cfFormat == self.formats.descriptor {
            let batch = operation.unwrap_or_else(|| self.remote.batch());
            let files = self.descriptions(&batch, true)?;
            let mut descriptors =
                Vec::with_capacity(4 + files.len() * size_of::<FILEDESCRIPTORW>());
            descriptors.extend_from_slice(&(files.len() as u32).to_le_bytes());
            for file in files.iter() {
                let name = file.name.encode_utf16().collect::<Vec<_>>();
                let mut filename = [0u16; 260];
                if name.len() >= filename.len() || name.contains(&0) {
                    return Err(STG_E_READFAULT.into());
                }
                filename[..name.len()].copy_from_slice(&name);
                let descriptor = FILEDESCRIPTORW {
                    cFileName: filename,
                    dwFlags: (FD_ATTRIBUTES.0 | FD_FILESIZE.0 | FD_PROGRESSUI.0 | FD_UNICODE.0)
                        as u32,
                    dwFileAttributes: 0x80, // FILE_ATTRIBUTE_NORMAL
                    nFileSizeHigh: (file.length >> 32) as u32,
                    nFileSizeLow: file.length as u32,
                    ..Default::default()
                };
                // FILEDESCRIPTORW is made up of 72 header bytes and 260 UTF-16
                // characters, all initialized by the struct construction above.
                const { assert!(size_of::<FILEDESCRIPTORW>() == 592) };
                let bytes = unsafe {
                    std::slice::from_raw_parts(
                        (&descriptor as *const FILEDESCRIPTORW).cast::<u8>(),
                        size_of::<FILEDESCRIPTORW>(),
                    )
                };
                descriptors.extend_from_slice(bytes);
            }
            medium(&descriptors)
        } else if format.cfFormat == self.formats.contents {
            let index = usize::try_from(format.lindex).map_err(|_| DV_E_LINDEX)?;
            let batch = operation.unwrap_or_else(|| self.remote.batch());
            let files = self.descriptions(&batch, false)?;
            if index >= files.len() {
                return Err(DV_E_LINDEX.into());
            }
            // descriptions has already loaded the manifest without blocking the apartment.
            let file = batch
                .open(index, None)
                .map_err(|_| self.read_error(&batch))?;
            let stream = IStream::from(FileStream {
                file: Arc::new(file),
                batch,
                source: self.remote.clone(),
                offset: Cell::new(0),
                busy: Cell::new(false),
            });
            Ok(STGMEDIUM {
                tymed: TYMED_ISTREAM.0 as u32,
                u: STGMEDIUM_0 {
                    pstm: ManuallyDrop::new(Some(stream)),
                },
                ..Default::default()
            })
        } else if format.cfFormat == self.formats.effect {
            medium(&1u32.to_le_bytes())
        } else {
            medium(MARKER)
        }
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> WinResult<()> {
        Err(DV_E_FORMATETC.into())
    }

    fn QueryGetData(&self, format: *const FORMATETC) -> HRESULT {
        unsafe { format.as_ref() }.map_or(E_POINTER, |value| self.formats.query(value))
    }

    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, result: *mut FORMATETC) -> HRESULT {
        let Some(result) = (unsafe { result.as_mut() }) else {
            return E_POINTER;
        };
        result.ptd = ptr::null_mut();
        DATA_S_SAMEFORMATETC
    }

    fn SetData(&self, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> WinResult<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, direction: u32) -> WinResult<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        unsafe { SHCreateStdEnumFmtEtc(&self.formats.enumerated()) }
    }

    fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Option<&IAdviseSink>) -> WinResult<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _: u32) -> WinResult<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> WinResult<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

fn medium(bytes: &[u8]) -> WinResult<STGMEDIUM> {
    let memory = Memory::allocate(bytes).map_err(|_| E_OUTOFMEMORY)?;
    let handle = HGLOBAL(memory.0);
    std::mem::forget(memory);
    Ok(STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 { hGlobal: handle },
        ..Default::default()
    })
}

// The event is shared with the Rust worker until it sends or drops its reply.
struct EventHandle(usize);

impl Drop for EventHandle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0 as _) };
    }
}

struct ReplyEvent(Arc<EventHandle>);

impl ReplyEvent {
    fn new() -> WinResult<Self> {
        let handle = unsafe { CreateEventW(ptr::null(), 0, 0, ptr::null()) };
        if handle.is_null() {
            return Err(windows::core::Error::from_win32());
        }
        Ok(Self(Arc::new(EventHandle(handle as usize))))
    }
}

impl FileRequestWait for ReplyEvent {
    fn wake_on_reply(&self) -> Box<dyn FnOnce() + Send> {
        let handle = self.0.clone();
        Box::new(move || unsafe {
            SetEvent(handle.0 as _);
        })
    }

    fn wait_for_reply(&self, timeout: Duration) -> Result<()> {
        // A plain blocking wait would prevent EndOperation from entering the OLE STA.
        unsafe {
            CoWaitForMultipleHandles(
                COWAIT_DISPATCH_CALLS.0 as u32,
                timeout.as_millis() as u32,
                &[HANDLE(self.0 .0 as _)],
            )?;
        }
        Ok(())
    }
}

fn batch_error(batch: &RemoteFileBatch, source: &RemoteFiles) -> HRESULT {
    if batch.cancelled() {
        HRESULT::from_win32(ERROR_CANCELLED)
    } else if !source.authorized() {
        STG_E_REVERTED
    } else {
        STG_E_READFAULT
    }
}

struct StreamCall<'a>(&'a Cell<bool>);

impl Drop for StreamCall<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

#[implement(IStream)]
struct FileStream {
    file: Arc<RemoteFile>,
    batch: Arc<RemoteFileBatch>,
    source: Arc<RemoteFiles>,
    offset: Cell<u64>,
    busy: Cell<bool>,
}

impl FileStream {
    fn begin_call(&self) -> WinResult<StreamCall<'_>> {
        if self.busy.replace(true) {
            return Err(STG_E_INUSE.into());
        }
        Ok(StreamCall(&self.busy))
    }

    fn read(&self, output: &mut [u8]) -> WinResult<usize> {
        if self.batch.cancelled() || !self.source.authorized() {
            return Err(batch_error(&self.batch, &self.source).into());
        }
        let mut offset = self.offset.get();
        let bytes = output
            .len()
            .min(self.file.description().length.saturating_sub(offset) as usize);
        for piece in output[..bytes].chunks_mut(MAX_FILE_READ) {
            let event = ReplyEvent::new()?;
            self.file
                .read_with_wait(offset, piece, Some(&event))
                .map_err(|_| batch_error(&self.batch, &self.source))?;
            offset += piece.len() as u64;
        }
        self.offset.set(offset);
        Ok(bytes)
    }
}

impl ISequentialStream_Impl for FileStream_Impl {
    fn Read(&self, output: *mut c_void, requested: u32, read: *mut u32) -> HRESULT {
        unsafe {
            if !read.is_null() {
                read.write(0);
            }
        }
        if requested == 0 {
            return S_OK;
        }
        if output.is_null() || requested as usize > isize::MAX as usize {
            return STG_E_INVALIDPOINTER;
        }
        let _call = match self.begin_call() {
            Ok(call) => call,
            Err(error) => return error.code(),
        };
        let output =
            unsafe { std::slice::from_raw_parts_mut(output.cast::<u8>(), requested as usize) };
        match self.read(output) {
            Ok(actual) => {
                if !read.is_null() {
                    unsafe { read.write(actual as u32) };
                }
                if actual == output.len() {
                    S_OK
                } else {
                    S_FALSE
                }
            }
            Err(error) => error.code(),
        }
    }

    fn Write(&self, _: *const c_void, _: u32, written: *mut u32) -> HRESULT {
        if !written.is_null() {
            unsafe { written.write(0) };
        }
        STG_E_ACCESSDENIED
    }
}

impl IStream_Impl for FileStream_Impl {
    fn Seek(&self, delta: i64, origin: STREAM_SEEK, result: *mut u64) -> WinResult<()> {
        let _call = self.begin_call()?;
        let base = match origin {
            STREAM_SEEK_SET => 0,
            STREAM_SEEK_CUR => self.offset.get(),
            STREAM_SEEK_END => self.file.description().length,
            _ => return Err(STG_E_INVALIDFUNCTION.into()),
        };
        let offset = if origin == STREAM_SEEK_SET {
            // COM defines the SET argument as an unsigned displacement.
            delta as u64
        } else {
            base.checked_add_signed(delta)
                .ok_or(STG_E_INVALIDFUNCTION)?
        };
        self.offset.set(offset);
        if !result.is_null() {
            unsafe { result.write(offset) };
        }
        Ok(())
    }

    fn SetSize(&self, _: u64) -> WinResult<()> {
        Err(STG_E_ACCESSDENIED.into())
    }

    fn CopyTo(
        &self,
        target: Option<&IStream>,
        requested: u64,
        read: *mut u64,
        written: *mut u64,
    ) -> WinResult<()> {
        let mut total_read = 0u64;
        let mut total_written = 0u64;
        let mut copy = || -> WinResult<()> {
            let _call = self.begin_call()?;
            let target = target.ok_or(E_POINTER)?;
            let available = self
                .file
                .description()
                .length
                .saturating_sub(self.offset.get());
            let mut buffer = vec![0; requested.min(available).min(MAX_FILE_READ as u64) as usize];
            while total_read < requested {
                let length = (requested - total_read).min(buffer.len() as u64) as usize;
                let actual = self.read(&mut buffer[..length])?;
                if actual == 0 {
                    break;
                }
                total_read += actual as u64;
                let mut count = 0;
                let result = unsafe {
                    target.Write(buffer.as_ptr().cast(), actual as u32, Some(&mut count))
                };
                total_written += u64::from(count);
                result.ok()?;
                if count as usize != actual {
                    return Err(STG_E_MEDIUMFULL.into());
                }
            }
            Ok(())
        };
        let result = copy();
        unsafe {
            if !read.is_null() {
                read.write(total_read);
            }
            if !written.is_null() {
                written.write(total_written);
            }
        }
        result
    }

    fn Commit(&self, _: &STGC) -> WinResult<()> {
        Err(STG_E_ACCESSDENIED.into())
    }

    fn Revert(&self) -> WinResult<()> {
        Err(STG_E_ACCESSDENIED.into())
    }

    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> WinResult<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> WinResult<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn Stat(&self, result: *mut STATSTG, flags: &STATFLAG) -> WinResult<()> {
        let Some(result) = (unsafe { result.as_mut() }) else {
            return Err(STG_E_INVALIDPOINTER.into());
        };
        let description = self.file.description();
        let mut info = STATSTG {
            r#type: STGTY_STREAM.0 as u32,
            cbSize: description.length,
            grfMode: STGM_READ,
            ..Default::default()
        };
        if *flags != STATFLAG_NONAME {
            let name = description
                .name
                .encode_utf16()
                .chain([0])
                .collect::<Vec<_>>();
            let memory = unsafe { CoTaskMemAlloc(size_of_val(name.as_slice())) }.cast::<u16>();
            if memory.is_null() {
                return Err(E_OUTOFMEMORY.into());
            }
            unsafe { ptr::copy_nonoverlapping(name.as_ptr(), memory, name.len()) };
            info.pwcsName = PWSTR(memory);
        }
        *result = info;
        Ok(())
    }

    fn Clone(&self) -> WinResult<IStream> {
        let _call = self.begin_call()?;
        if self.batch.cancelled() || !self.source.authorized() {
            return Err(batch_error(&self.batch, &self.source).into());
        }
        Ok(IStream::from(FileStream {
            file: self.file.clone(),
            batch: self.batch.clone(),
            source: self.source.clone(),
            offset: Cell::new(self.offset.get()),
            busy: Cell::new(false),
        }))
    }
}
