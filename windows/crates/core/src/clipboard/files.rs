//! On-demand I/O for an authenticated clipboard file revision.

use std::{
    future::pending,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc as blocking, Arc, Mutex,
    },
    time::Duration,
};

use quinn::{Connection, RecvStream, SendStream};
use tokio::{
    sync::{mpsc, watch},
    time::{timeout, Instant},
};

use super::file_wire::{
    self as wire, FileDescription, FileRevision, DESCRIBE, MARKER, MAX_BYTES, MAX_RANGE, READ,
};
use crate::Result;

const IDLE: Duration = Duration::from_secs(30);
const LIFETIME: Duration = Duration::from_secs(30 * 60);
pub const MAX_FILE_READ: usize = 8 * MAX_RANGE;
const BYTE_BUDGET: u64 = MAX_BYTES * 4;
const REQUEST_BUDGET: u64 = 1_048_576;

/// The platform owns the paths and verifies file identity before and after each read.
pub trait FileSelection: Send + Sync {
    fn descriptions(&self) -> &[FileDescription];

    /// Status 3 denotes a replaced or modified file. Status 6 denotes a source I/O error.
    fn read(&self, index: usize, offset: u64, length: usize) -> std::result::Result<Vec<u8>, u8>;
}

#[derive(Clone)]
pub(super) struct AuthorizedSource {
    pub revision: FileRevision,
    pub selected: Arc<dyn FileSelection>,
    pub current: Arc<dyn Fn() -> bool + Send + Sync>,
}

pub(super) type Source = Option<AuthorizedSource>;

pub(super) async fn serve(
    mut send: SendStream,
    mut recv: RecvStream,
    mut source: watch::Receiver<Source>,
    last_batch: Arc<AtomicU64>,
    reading: Arc<AtomicBool>,
) -> Result<()> {
    send.set_priority(-8)?;
    let mut header = [0; wire::STREAM_HEADER];
    header[0] = MARKER;
    timeout(Duration::from_secs(2), recv.read_exact(&mut header[1..])).await??;
    let (revision, batch) = wire::parse_header(&header)?;
    let authorization = timeout(
        Duration::from_secs(2),
        source.wait_for(|current| {
            current
                .as_ref()
                .is_some_and(|current| current.revision == revision)
        }),
    )
    .await??
    .as_ref()
    .unwrap()
    .clone();
    let selected = authorization.selected;
    if batch <= last_batch.fetch_max(batch, Ordering::Relaxed) {
        return Err("Repeated clipboard file batch".into());
    }

    let stopped = send.stopped();
    let work = async {
        let manifest = wire::encode_manifest(selected.descriptions())?;
        let mut sequence = 0;
        let mut bytes = 0;
        while let Some((number, kind, request)) =
            timeout(IDLE, wire::read_frame(&mut recv, 16)).await??
        {
            if number <= sequence {
                return Err("Out-of-order clipboard file request".into());
            }
            sequence = number;
            let mut fail = false;
            let payload = if !(authorization.current)() {
                fail = true;
                vec![4]
            } else if sequence > REQUEST_BUDGET {
                fail = true;
                vec![7]
            } else {
                match (kind, request.as_slice()) {
                    (DESCRIBE, []) => {
                        // An empty file may be created from its descriptor alone.
                        let files = selected.clone();
                        let validated = timeout(
                            IDLE,
                            tokio::task::spawn_blocking(move || {
                                for index in 0..files.descriptions().len() {
                                    files.read(index, 0, 0)?;
                                }
                                Ok::<(), u8>(())
                            }),
                        )
                        .await??;
                        match validated {
                            Ok(()) => success(manifest.clone()),
                            Err(status) => {
                                fail = true;
                                vec![if status == 6 { 6 } else { 3 }]
                            }
                        }
                    }
                    (READ, [_, _, _, _, _, _, _, _, _, _, _, _, _, _, _, _]) => {
                        let index = u32::from_be_bytes(request[..4].try_into()?) as usize;
                        let offset = u64::from_be_bytes(request[4..12].try_into()?);
                        let length = u32::from_be_bytes(request[12..].try_into()?) as usize;
                        let range = selected
                            .descriptions()
                            .get(index)
                            .ok_or(2)
                            .and_then(|description| wire::range(description, offset, length));
                        match range {
                            Err(status) => vec![status],
                            Ok(()) if bytes + length as u64 > BYTE_BUDGET => {
                                fail = true;
                                vec![7]
                            }
                            Ok(()) => {
                                if length > 0 {
                                    reading.store(true, Ordering::Relaxed);
                                }
                                let selected = selected.clone();
                                let read = timeout(
                                    IDLE,
                                    tokio::task::spawn_blocking(move || {
                                        selected.read(index, offset, length)
                                    }),
                                )
                                .await??;
                                match read {
                                    Ok(data) if data.len() == length => {
                                        bytes += length as u64;
                                        success(data)
                                    }
                                    _ => {
                                        fail = true;
                                        vec![match read {
                                            Err(6) => 6,
                                            _ => 3,
                                        }]
                                    }
                                }
                            }
                        }
                    }
                    _ => {
                        fail = true;
                        vec![5]
                    }
                }
            };
            if !fail && !(authorization.current)() {
                timeout(
                    IDLE,
                    send.write_all(&wire::encode_frame(number, kind, &[4])),
                )
                .await??;
                break;
            }
            // Revocation is selected with priority over producing another response.
            timeout(
                IDLE,
                send.write_all(&wire::encode_frame(number, kind, &payload)),
            )
            .await??;
            if fail {
                break;
            }
        }
        send.finish()?;
        Ok(())
    };
    let result = tokio::select! {
        biased;
        _ = source.changed() => Err("Clipboard file revision revoked".into()),
        _ = stopped => Err("Clipboard file consumer stopped reading".into()),
        result = timeout(LIFETIME, work) => result?,
    };
    if result.is_err() {
        let _ = send.reset(0x32u8.into());
        let _ = recv.stop(0x32u8.into());
    }
    result
}

fn success(mut data: Vec<u8>) -> Vec<u8> {
    data.insert(0, 0);
    data
}

struct Request {
    lease: Lease,
    kind: u8,
    payload: Vec<u8>,
    reply: blocking::SyncSender<Result<Vec<u8>>>,
    _wake: WakeOnDrop,
}

struct WakeOnDrop(Option<Box<dyn FnOnce() + Send>>);

impl Drop for WakeOnDrop {
    fn drop(&mut self) {
        if let Some(wake) = self.0.take() {
            wake();
        }
    }
}

/// Allows a native consumer to dispatch calls while waiting for a file reply.
pub trait FileRequestWait {
    fn wake_on_reply(&self) -> Box<dyn FnOnce() + Send>;
    fn wait_for_reply(&self, timeout: Duration) -> Result<()>;
}

#[derive(Clone)]
struct Lease {
    generation: u64,
    count: Arc<AtomicUsize>,
    cancelled: watch::Receiver<bool>,
}

struct Leases {
    generation: u64,
    count: Arc<AtomicUsize>,
    cancelled: watch::Sender<bool>,
}

impl Default for Leases {
    fn default() -> Self {
        Self {
            generation: 0,
            count: Arc::default(),
            cancelled: watch::channel(false).0,
        }
    }
}

impl Leases {
    fn snapshot(&self) -> Lease {
        Lease {
            generation: self.generation,
            count: self.count.clone(),
            cancelled: self.cancelled.subscribe(),
        }
    }

    fn expire(&mut self) {
        self.generation += 1;
        self.count = Arc::default();
        self.cancelled = watch::channel(false).0;
    }
}

/// A native data object retains one reference to this entry. IStreams retain leases
/// so their range requests can share a single QUIC stream.
pub struct RemoteFiles {
    requests: mpsc::Sender<Request>,
    current: watch::Receiver<Option<FileRevision>>,
    revision: FileRevision,
    leases: Arc<Mutex<Leases>>,
    manifest: Mutex<Option<Arc<[FileDescription]>>>,
    count: usize,
}

impl RemoteFiles {
    pub(super) fn start(
        connection: Connection,
        revision: FileRevision,
        current: watch::Receiver<Option<FileRevision>>,
        batch_ids: Arc<AtomicU64>,
        count: usize,
    ) -> Arc<Self> {
        let (requests, receiver) = mpsc::channel(16);
        let leases = Arc::new(Mutex::new(Leases::default()));
        tokio::spawn(client(
            connection,
            revision,
            current.clone(),
            receiver,
            leases.clone(),
            batch_ids,
        ));
        Arc::new(Self {
            requests,
            current,
            revision,
            leases,
            manifest: Mutex::new(None),
            count,
        })
    }

    pub fn authorized(&self) -> bool {
        *self.current.borrow() == Some(self.revision)
    }

    /// Called by a native clipboard consumer outside the input/runtime threads.
    pub fn describe(&self) -> Result<Arc<[FileDescription]>> {
        self.describe_in(self.snapshot(), false, None)
    }

    /// The shell can ask for descriptors again when pasting the same entry.
    pub fn refresh_descriptions(&self) -> Result<Arc<[FileDescription]>> {
        self.describe_in(self.snapshot(), true, None)
    }

    fn snapshot(&self) -> Lease {
        self.leases.lock().unwrap().snapshot()
    }

    fn describe_in(
        &self,
        lease: Lease,
        refresh: bool,
        wait: Option<&dyn FileRequestWait>,
    ) -> Result<Arc<[FileDescription]>> {
        self.check_lease(&lease)?;
        if !refresh {
            if let Some(files) = &*self.manifest.lock().unwrap() {
                return Ok(files.clone());
            }
        }
        let bytes = self.request(lease, DESCRIBE, Vec::new(), wait)?;
        let files: Arc<[FileDescription]> = wire::decode_manifest(&bytes)?.into();
        let mut manifest = self.manifest.lock().unwrap();
        if files.len() != self.count
            || manifest
                .as_ref()
                .is_some_and(|previous| **previous != *files)
        {
            return Err("Clipboard file list did not match assignment".into());
        }
        *manifest = Some(files.clone());
        Ok(files)
    }

    pub fn batch(self: &Arc<Self>) -> Arc<RemoteFileBatch> {
        let leases = self.leases.lock().unwrap();
        let lease = leases.snapshot();
        lease.count.fetch_add(1, Ordering::Relaxed);
        Arc::new(RemoteFileBatch {
            source: self.clone(),
            lease,
        })
    }

    pub fn open(self: &Arc<Self>, index: usize) -> Result<RemoteFile> {
        self.batch().open(index, None)
    }

    fn check_lease(&self, lease: &Lease) -> Result<()> {
        if !self.authorized() {
            return Err("Clipboard file revision revoked".into());
        }
        if self.leases.lock().unwrap().generation != lease.generation {
            return Err("Clipboard file batch is no longer active".into());
        }
        Ok(())
    }

    fn request(
        &self,
        lease: Lease,
        kind: u8,
        payload: Vec<u8>,
        wait: Option<&dyn FileRequestWait>,
    ) -> Result<Vec<u8>> {
        self.check_lease(&lease)?;
        let (reply, result) = blocking::sync_channel(1);
        self.requests
            .try_send(Request {
                lease: lease.clone(),
                kind,
                payload,
                reply,
                _wake: WakeOnDrop(wait.map(FileRequestWait::wake_on_reply)),
            })
            .map_err(|error| error.to_string())?;
        let data = match wait {
            Some(wait) => {
                wait.wait_for_reply(IDLE)?;
                result.try_recv()??
            }
            None => result.recv_timeout(IDLE)??,
        };
        self.check_lease(&lease)?;
        Ok(data)
    }
}

/// A single paste owns a lease on the current QUIC batch. Canceling does not
/// revoke the clipboard revision, so a subsequent paste can obtain a new lease.
pub struct RemoteFileBatch {
    source: Arc<RemoteFiles>,
    lease: Lease,
}

impl RemoteFileBatch {
    pub fn cancel(&self) {
        let mut leases = self.source.leases.lock().unwrap();
        if leases.generation == self.lease.generation {
            leases.cancelled.send_replace(true);
            leases.expire();
        }
    }

    pub fn cancelled(&self) -> bool {
        *self.lease.cancelled.borrow()
    }

    pub fn describe(
        &self,
        refresh: bool,
        wait: Option<&dyn FileRequestWait>,
    ) -> Result<Arc<[FileDescription]>> {
        self.source.describe_in(self.lease.clone(), refresh, wait)
    }

    pub fn open(
        self: &Arc<Self>,
        index: usize,
        wait: Option<&dyn FileRequestWait>,
    ) -> Result<RemoteFile> {
        let files = self.describe(false, wait)?;
        if files.get(index).is_none() {
            return Err("Clipboard file unavailable".into());
        }
        Ok(RemoteFile {
            batch: self.clone(),
            files,
            index,
        })
    }
}

impl Drop for RemoteFileBatch {
    fn drop(&mut self) {
        self.lease.count.fetch_sub(1, Ordering::Release);
    }
}

pub struct RemoteFile {
    batch: Arc<RemoteFileBatch>,
    files: Arc<[FileDescription]>,
    index: usize,
}

impl RemoteFile {
    pub fn description(&self) -> &FileDescription {
        &self.files[self.index]
    }

    pub fn read(&self, offset: u64, output: &mut [u8]) -> Result<()> {
        self.read_with_wait(offset, output, None)
    }

    pub fn read_with_wait(
        &self,
        offset: u64,
        output: &mut [u8],
        wait: Option<&dyn FileRequestWait>,
    ) -> Result<()> {
        self.batch.source.check_lease(&self.batch.lease)?;
        if output.len() > MAX_FILE_READ
            || offset
                .checked_add(output.len() as u64)
                .is_none_or(|end| end > self.description().length)
        {
            return Err("Clipboard file range invalid".into());
        }
        if output.is_empty() {
            return Ok(());
        }
        let mut request = Vec::with_capacity(16);
        request.extend_from_slice(&(self.index as u32).to_be_bytes());
        request.extend_from_slice(&offset.to_be_bytes());
        request.extend_from_slice(&(output.len() as u32).to_be_bytes());
        let data = self
            .batch
            .source
            .request(self.batch.lease.clone(), READ, request, wait)?;
        if output.len() != data.len() {
            return Err("Clipboard file response has incorrect length".into());
        }
        output.copy_from_slice(&data);
        Ok(())
    }
}

struct ClientBatch {
    lease: Lease,
    send: SendStream,
    recv: RecvStream,
    started: Instant,
    last_progress: Instant,
    sequence: u64,
    bytes: u64,
}

impl ClientBatch {
    async fn open(connection: &Connection, lease: Lease) -> Result<Self> {
        let (send, recv) = connection.open_bi().await?;
        send.set_priority(-8)?;
        Ok(Self {
            lease,
            send,
            recv,
            started: Instant::now(),
            last_progress: Instant::now(),
            sequence: 0,
            bytes: 0,
        })
    }

    async fn request(&mut self, kind: u8, payload: &[u8]) -> Result<Vec<u8>> {
        if kind == READ {
            return self.read_ranges(payload).await;
        }
        self.sequence += 1;
        self.send
            .write_all(&wire::encode_frame(self.sequence, kind, payload))
            .await?;
        self.reply(self.sequence, kind, wire::MAX_MANIFEST).await
    }

    async fn read_ranges(&mut self, payload: &[u8]) -> Result<Vec<u8>> {
        let offset = u64::from_be_bytes(payload[4..12].try_into()?);
        let length = u32::from_be_bytes(payload[12..16].try_into()?) as usize;
        let first = self.sequence + 1;
        let mut frames = Vec::new();
        for start in (0..length).step_by(MAX_RANGE) {
            let count = (length - start).min(MAX_RANGE);
            let mut range = [0; 16];
            range[..4].copy_from_slice(&payload[..4]);
            range[4..12].copy_from_slice(&(offset + start as u64).to_be_bytes());
            range[12..].copy_from_slice(&(count as u32).to_be_bytes());
            self.sequence += 1;
            frames.extend(wire::encode_frame(self.sequence, READ, &range));
        }
        self.send.write_all(&frames).await?;
        let mut output = Vec::with_capacity(length);
        for start in (0..length).step_by(MAX_RANGE) {
            let count = (length - start).min(MAX_RANGE);
            let data = self
                .reply(first + (start / MAX_RANGE) as u64, READ, count)
                .await?;
            if data.len() != count {
                return Err("Clipboard file response has incorrect length".into());
            }
            self.bytes += count as u64;
            if self.bytes > BYTE_BUDGET {
                return Err("Clipboard file read exceeded byte budget".into());
            }
            output.extend(data);
        }
        Ok(output)
    }

    async fn reply(&mut self, sequence: u64, kind: u8, limit: usize) -> Result<Vec<u8>> {
        let (number, reply_kind, mut bytes) = wire::read_frame(&mut self.recv, limit + 1)
            .await?
            .ok_or("Clipboard file stream closed")?;
        if number != sequence || reply_kind != kind || bytes.first() != Some(&0) {
            return Err("Clipboard file read failed".into());
        }
        bytes.remove(0);
        self.last_progress = Instant::now();
        Ok(bytes)
    }

    fn expired(&self) -> bool {
        self.last_progress.elapsed() >= IDLE || self.started.elapsed() >= LIFETIME
    }

    fn abort(mut self) {
        let _ = self.send.reset(0x32u8.into());
        let _ = self.recv.stop(0x32u8.into());
    }

    async fn finish(mut self) {
        let _ = self.send.finish();
        // Drain the outstanding range replies so the peer sees EOF and releases
        // its single incoming batch before retry.
        let drained = timeout(Duration::from_secs(2), async {
            while self.recv.read_chunk(MAX_RANGE, true).await?.is_some() {}
            Ok::<(), quinn::ReadError>(())
        })
        .await;
        if !matches!(drained, Ok(Ok(()))) {
            self.abort();
        }
    }
}

async fn client(
    connection: Connection,
    revision: FileRevision,
    mut current: watch::Receiver<Option<FileRevision>>,
    mut requests: mpsc::Receiver<Request>,
    leases: Arc<Mutex<Leases>>,
    ids: Arc<AtomicU64>,
) {
    let mut batch: Option<ClientBatch> = None;
    let mut timer = tokio::time::interval(Duration::from_millis(100));
    while *current.borrow() == Some(revision) {
        let request = tokio::select! {
            biased;
            _ = current.changed() => break,
            _ = async {
                match &mut batch {
                    Some(batch) => { let _ = batch.lease.cancelled.wait_for(|value| *value).await; }
                    None => pending().await,
                }
            } => {
                batch.take().unwrap().finish().await;
                continue;
            },
            request = requests.recv() => match request {
                Some(request) => request,
                None => break,
            },
            _ = timer.tick() => {
                let expired = batch.as_ref().is_some_and(ClientBatch::expired);
                let unleased = {
                    let mut leases = leases.lock().unwrap();
                    if expired && batch.as_ref().is_some_and(|active| active.lease.generation == leases.generation) {
                        leases.expire();
                    }
                    leases.count.load(Ordering::Acquire) == 0
                };
                if unleased {
                    if let Some(batch) = batch.take() {
                        batch.finish().await;
                    }
                }
                continue;
            }
        };
        if batch.as_ref().is_some_and(ClientBatch::expired) {
            let expired = batch.take().unwrap();
            {
                let mut leases = leases.lock().unwrap();
                if expired.lease.generation == leases.generation {
                    leases.expire();
                }
            }
            expired.abort();
        }
        let generation = request.lease.generation;
        if generation != leases.lock().unwrap().generation {
            let _ = request
                .reply
                .try_send(Err("Clipboard file batch expired".into()));
            continue;
        }
        if batch
            .as_ref()
            .is_some_and(|active| active.lease.generation != generation)
        {
            batch.take().unwrap().finish().await;
        }
        let mut cancelled = request.lease.cancelled.clone();
        let work = async {
            if batch.is_none() {
                let id = ids.fetch_add(1, Ordering::Relaxed) + 1;
                batch = Some(ClientBatch::open(&connection, request.lease.clone()).await?);
                batch
                    .as_mut()
                    .unwrap()
                    .send
                    .write_all(&wire::stream_header(revision, id))
                    .await?;
            }
            let batch = batch.as_mut().unwrap();
            let limit = IDLE.min(LIFETIME.saturating_sub(batch.started.elapsed()));
            timeout(limit, batch.request(request.kind, &request.payload)).await?
        };
        let outcome = tokio::select! {
            biased;
            _ = current.changed() => break,
            _ = async { let _ = cancelled.wait_for(|value| *value).await; } => {
                let _ = request.reply.try_send(Err("Clipboard file batch cancelled".into()));
                drop(request);
                if let Some(batch) = batch.take() {
                    batch.finish().await;
                }
                continue;
            },
            outcome = timeout(IDLE, work) => outcome.unwrap_or_else(|err| Err(err.into())),
        };
        if outcome.is_err() {
            let mut leases = leases.lock().unwrap();
            if leases.generation == generation {
                leases.expire();
            }
            if let Some(batch) = batch.take() {
                batch.abort();
            }
        }
        let _ = request.reply.try_send(outcome);
    }
    if let Some(batch) = batch {
        batch.abort();
    }
}
