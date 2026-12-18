//! On-demand I/O for an authenticated clipboard file revision.

use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc as blocking, Arc, Mutex,
    },
    time::Duration,
};

use quinn::{Connection, RecvStream, SendStream};
use tokio::{
    sync::{mpsc, watch},
    time::{sleep, timeout, Instant},
};

use super::file_wire::{
    self as wire, FileDescription, FileRevision, DESCRIBE, MARKER, MAX_BYTES, MAX_RANGE, READ,
};
use crate::Result;

const IDLE: Duration = Duration::from_secs(30);
const LIFETIME: Duration = Duration::from_secs(30 * 60);
const RATE: u64 = 16 * 1024 * 1024;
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
                                let started = Instant::now();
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
                                        let duration = Duration::from_nanos(
                                            length as u64 * 1_000_000_000 / RATE,
                                        );
                                        sleep(duration.saturating_sub(started.elapsed())).await;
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
    lease: Option<u64>,
    kind: u8,
    payload: Vec<u8>,
    reply: blocking::SyncSender<Result<Vec<u8>>>,
}

#[derive(Default)]
struct Leases {
    generation: u64,
    count: Arc<AtomicUsize>,
}

impl Leases {
    fn expire(&mut self) {
        self.generation += 1;
        self.count = Arc::new(AtomicUsize::new(0));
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
        if !self.authorized() {
            return Err("Clipboard file revision revoked".into());
        }
        let mut manifest = self.manifest.lock().unwrap();
        if let Some(files) = &*manifest {
            return Ok(files.clone());
        }
        self.fetch_descriptions(&mut manifest)
    }

    /// The shell can ask for descriptors again when pasting the same entry.
    pub fn refresh_descriptions(&self) -> Result<Arc<[FileDescription]>> {
        let mut manifest = self.manifest.lock().unwrap();
        self.fetch_descriptions(&mut manifest)
    }

    fn fetch_descriptions(
        &self,
        manifest: &mut Option<Arc<[FileDescription]>>,
    ) -> Result<Arc<[FileDescription]>> {
        let files: Arc<[FileDescription]> =
            wire::decode_manifest(&self.request(None, DESCRIBE, Vec::new())?)?.into();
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

    pub fn open(self: &Arc<Self>, index: usize) -> Result<RemoteFile> {
        let files = self.describe()?;
        if files.get(index).is_none() || !self.authorized() {
            return Err("Clipboard file unavailable".into());
        }
        let leases = self.leases.lock().unwrap();
        leases.count.fetch_add(1, Ordering::Relaxed);
        Ok(RemoteFile {
            source: self.clone(),
            files,
            index,
            generation: leases.generation,
            count: leases.count.clone(),
        })
    }

    fn request(&self, lease: Option<u64>, kind: u8, payload: Vec<u8>) -> Result<Vec<u8>> {
        if !self.authorized() {
            return Err("Clipboard file revision revoked".into());
        }
        let (reply, result) = blocking::sync_channel(1);
        self.requests.try_send(Request {
            lease,
            kind,
            payload,
            reply,
        })?;
        let data = result.recv_timeout(IDLE)??;
        if !self.authorized() {
            return Err("Clipboard file revision revoked".into());
        }
        Ok(data)
    }
}

pub struct RemoteFile {
    source: Arc<RemoteFiles>,
    files: Arc<[FileDescription]>,
    index: usize,
    generation: u64,
    count: Arc<AtomicUsize>,
}

impl RemoteFile {
    pub fn description(&self) -> &FileDescription {
        &self.files[self.index]
    }

    pub fn read(&self, offset: u64, output: &mut [u8]) -> Result<()> {
        if !self.source.authorized() {
            return Err("Clipboard file revision revoked".into());
        }
        wire::range(self.description(), offset, output.len())
            .map_err(|_| "Clipboard file range invalid")?;
        if output.is_empty() {
            return Ok(());
        }
        let mut request = Vec::with_capacity(16);
        request.extend_from_slice(&(self.index as u32).to_be_bytes());
        request.extend_from_slice(&offset.to_be_bytes());
        request.extend_from_slice(&(output.len() as u32).to_be_bytes());
        let data = self.source.request(Some(self.generation), READ, request)?;
        if output.len() != data.len() {
            return Err("Clipboard file response has incorrect length".into());
        }
        output.copy_from_slice(&data);
        Ok(())
    }
}

impl Drop for RemoteFile {
    fn drop(&mut self) {
        self.count.fetch_sub(1, Ordering::Release);
    }
}

struct ClientBatch {
    send: SendStream,
    recv: RecvStream,
    started: Instant,
    last_progress: Instant,
    sequence: u64,
    bytes: u64,
}

impl ClientBatch {
    async fn open(connection: &Connection, revision: FileRevision, id: u64) -> Result<Self> {
        let (mut send, recv) = connection.open_bi().await?;
        send.write_all(&wire::stream_header(revision, id)).await?;
        Ok(Self {
            send,
            recv,
            started: Instant::now(),
            last_progress: Instant::now(),
            sequence: 0,
            bytes: 0,
        })
    }

    async fn request(&mut self, kind: u8, payload: &[u8]) -> Result<Vec<u8>> {
        self.sequence += 1;
        self.send
            .write_all(&wire::encode_frame(self.sequence, kind, payload))
            .await?;
        let limit = if kind == DESCRIBE {
            wire::MAX_MANIFEST
        } else {
            MAX_RANGE
        };
        let (number, reply_kind, mut bytes) = wire::read_frame(&mut self.recv, limit + 1)
            .await?
            .ok_or("Clipboard file stream closed")?;
        if number != self.sequence || reply_kind != kind || bytes.first() != Some(&0) {
            return Err("Clipboard file read failed".into());
        }
        bytes.remove(0);
        if kind == READ {
            self.bytes += bytes.len() as u64;
            if self.bytes > BYTE_BUDGET {
                return Err("Clipboard file read exceeded byte budget".into());
            }
        }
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
        // Wait for peer FIN before starting another batch on this connection.
        let _ = timeout(Duration::from_secs(2), self.recv.read_chunk(1, true)).await;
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
            request = requests.recv() => match request {
                Some(request) => request,
                None => break,
            },
            _ = timer.tick() => {
                let expired = batch.as_ref().is_some_and(ClientBatch::expired);
                let unleased = {
                    let mut leases = leases.lock().unwrap();
                    if expired {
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
            leases.lock().unwrap().expire();
            batch.take().unwrap().finish().await;
        }
        if request
            .lease
            .is_some_and(|lease| lease != leases.lock().unwrap().generation)
        {
            let _ = request
                .reply
                .try_send(Err("Clipboard file batch expired".into()));
            continue;
        }
        let work = async {
            if batch.is_none() {
                let id = ids.fetch_add(1, Ordering::Relaxed) + 1;
                batch = Some(ClientBatch::open(&connection, revision, id).await?);
            }
            let batch = batch.as_mut().unwrap();
            let limit = IDLE.min(LIFETIME.saturating_sub(batch.started.elapsed()));
            timeout(limit, batch.request(request.kind, &request.payload)).await?
        };
        let outcome = tokio::select! {
            biased;
            _ = current.changed() => break,
            outcome = timeout(IDLE, work) => outcome.unwrap_or_else(|err| Err(err.into())),
        };
        let failed = outcome.is_err();
        let _ = request.reply.try_send(outcome);
        if failed {
            leases.lock().unwrap().expire();
            if let Some(batch) = batch.take() {
                batch.abort();
            }
        }
    }
    if let Some(batch) = batch {
        batch.abort();
    }
}
