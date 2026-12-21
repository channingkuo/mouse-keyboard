//! Clipboard authorization, ordering and transfer for an authenticated input session.

mod file_wire;
mod files;

pub use file_wire::{FileDescription, MAX_FILES, MAX_RANGE};
pub use files::{
    FileRequestWait, FileSelection, RemoteFile, RemoteFileBatch, RemoteFiles, MAX_FILE_READ,
};

use file_wire::FileRevision;
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

use quinn::{Connection, RecvStream, SendStream};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{mpsc, watch, Semaphore},
    task::JoinHandle,
    time::{interval, sleep, timeout, Instant, MissedTickBehavior},
};

use crate::Result;

pub(crate) type Preference = (bool, u64);
pub(crate) type PreferenceSender = watch::Sender<Preference>;
pub(crate) type PreferenceReceiver = watch::Receiver<Preference>;

const TEXT_LIMIT: usize = 256 * 1024;
const PNG_LIMIT: usize = 32 * 1024 * 1024;
const HEADER: usize = 24;
const DATA_STREAM: u8 = 0x44;
const CHUNK: usize = 16 * 1024;
const STOP: u8 = 0x32;
const POLL: Duration = Duration::from_millis(80);
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Default, Debug, PartialEq, Eq)]
pub struct ClipboardItem {
    pub text: Vec<u8>,
    pub png: Vec<u8>,
}

impl ClipboardItem {
    fn retain_supported(&mut self) {
        if self.text.len() > TEXT_LIMIT || std::str::from_utf8(&self.text).is_err() {
            self.text.clear();
        }
        if !valid_png_header(&self.png) {
            self.png.clear();
        }
    }

    fn is_empty(&self) -> bool {
        self.text.is_empty() && self.png.is_empty()
    }
}

/// Bound allocations before a platform decoder expands the PNG.
pub fn valid_png_header(png: &[u8]) -> bool {
    if !(33..=PNG_LIMIT).contains(&png.len())
        || !png.starts_with(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR")
    {
        return false;
    }
    let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
    (1..=8192).contains(&width) && (1..=8192).contains(&height) && width * height <= 8_388_608
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipboardProgress {
    pub received: usize,
    pub total: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClipboardStatus {
    #[default]
    Off,
    Waiting,
    Unsupported,
    Active,
    Failed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClipboardFilesStatus {
    #[default]
    Off,
    Waiting,
    Unsupported,
    Ready,
    Paste,
    Reading,
    Failed,
}

pub trait ClipboardPlatform: Send + Sync {
    fn version(&self) -> Result<u64>;

    fn supports_files(&self) -> bool {
        false
    }

    fn owns_files(&self, _expected: u64) -> bool {
        false
    }

    fn read_files(&self, _expected: u64) -> Result<Option<Arc<dyn FileSelection>>> {
        Ok(None)
    }

    fn write_files(&self, _expected: u64, _remote: Arc<RemoteFiles>) -> Result<Option<u64>> {
        Ok(None)
    }

    fn supports(&self, expected: u64) -> Result<bool> {
        Ok(self.version()? == expected)
    }

    fn read(&self, expected: u64) -> Result<Option<ClipboardItem>>;

    /// Return the final OS sequence number, or None if the clipboard was changed.
    fn write(&self, expected: u64, item: ClipboardItem) -> Result<Option<u64>>;

    fn write_if(
        &self,
        expected: u64,
        item: ClipboardItem,
        permitted: &(dyn Fn() -> bool + Sync),
    ) -> Result<Option<u64>> {
        if permitted() {
            self.write(expected, item)
        } else {
            Ok(None)
        }
    }

    /// Return true if a visible receive operation was cancelled.
    fn progress(&self, _progress: Option<ClipboardProgress>) -> bool {
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Revision {
    pub(crate) generation: u64,
    pub(crate) version: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Message {
    State(bool),
    Begin(u64),
    Ready(u64),
    FileState(bool),
    FileBegin(u64),
    FileReady(u64),
    Offer {
        generation: u64,
        sequence: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<ItemKind>,
        #[serde(default, skip_serializing_if = "Option::is_none", rename = "fileCount")]
        file_count: Option<u32>,
    },
    Assign {
        generation: u64,
        sequence: u64,
        version: u64,
        controller: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<ItemKind>,
        #[serde(default, skip_serializing_if = "Option::is_none", rename = "fileCount")]
        file_count: Option<u32>,
    },
    Cancel(Revision),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ItemKind {
    File,
}

#[derive(Default)]
struct FileState {
    enabled: bool,
    peer: bool,
    failed: bool,
    generation: u64,
    latest: u64,
    ready: bool,
    assigned: Option<Revision>,
    pending: Option<Arc<dyn FileSelection>>,
}

#[derive(Clone, Copy)]
struct Award {
    revision: Revision,
    sequence: u64,
    controller: bool,
}

#[derive(Default)]
struct State {
    local: bool,
    peer: bool,
    generation: u64,
    latest_generation: u64,
    ready: bool,
    version: u64,
    received_version: u64,
    sequence: u64,
    peer_sequence: u64,
    pending: Option<(u64, u64)>,
    observed: Option<u64>,
}

impl State {
    fn clear(&mut self) {
        self.generation = 0;
        self.ready = false;
        self.version = 0;
        self.received_version = 0;
        self.sequence = 0;
        self.peer_sequence = 0;
        self.pending = None;
        self.observed = None;
    }

    fn start(&mut self, generation: u64, baseline: Option<u64>) {
        self.clear();
        self.generation = generation;
        self.latest_generation = generation;
        self.observed = baseline;
    }

    fn offer(&mut self, observed: u64, file_count: Option<u32>) -> Message {
        self.sequence += 1;
        self.pending = Some((self.sequence, observed));
        Message::Offer {
            generation: self.generation,
            sequence: self.sequence,
            kind: file_count.map(|_| ItemKind::File),
            file_count,
        }
    }

    fn assign(&self, sequence: u64, controller: bool, file_count: Option<u32>) -> Message {
        Message::Assign {
            generation: self.generation,
            sequence,
            version: self.version + 1,
            controller,
            kind: file_count.map(|_| ItemKind::File),
            file_count,
        }
    }

    fn accept(&mut self, award: Award) -> bool {
        if !self.ready
            || award.revision.generation != self.generation
            || award.revision.version <= self.version
        {
            return false;
        }
        self.version = award.revision.version;
        true
    }
}

pub(crate) struct Link {
    pub(crate) incoming: mpsc::Sender<Message>,
    outgoing: mpsc::Receiver<Message>,
    task: JoinHandle<()>,
    expected: watch::Sender<Option<(Revision, bool)>>,
}

impl Link {
    pub(crate) fn forward(link: &mut Option<Self>, message: Message) -> bool {
        if link
            .as_ref()
            .is_some_and(|link| link.incoming.try_send(message).is_err())
        {
            *link = None;
            return false;
        }
        true
    }

    pub(crate) async fn outgoing(link: &mut Option<Self>) -> Option<Message> {
        if let Some(link) = link {
            return link.outgoing.recv().await;
        }
        std::future::pending().await
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.expected.send_replace(None);
        self.task.abort();
    }
}

type Report = Arc<dyn Fn(ClipboardStatus) + Send + Sync>;

#[derive(Clone)]
pub(crate) struct Service {
    pub(crate) platform: Arc<dyn ClipboardPlatform>,
    pub(crate) enabled: PreferenceReceiver,
    pub(crate) report: Report,
    pub(crate) files_enabled: Option<PreferenceReceiver>,
    pub(crate) report_files: Option<Arc<dyn Fn(ClipboardFilesStatus) + Send + Sync>>,
    io: Arc<Semaphore>,
}

impl Service {
    pub(crate) fn new(
        platform: Arc<dyn ClipboardPlatform>,
        enabled: PreferenceReceiver,
        report: Report,
    ) -> Self {
        Self {
            platform,
            enabled,
            report,
            files_enabled: None,
            report_files: None,
            io: Arc::new(Semaphore::new(1)),
        }
    }

    #[cfg(test)]
    pub(crate) fn start(&self, controller: bool, connection: Connection) -> Link {
        self.start_protocol(controller, connection, false)
    }

    pub(crate) fn start_protocol(
        &self,
        controller: bool,
        connection: Connection,
        v3: bool,
    ) -> Link {
        let (incoming, messages) = mpsc::channel(16);
        let (replies, outgoing) = mpsc::channel(16);
        let worker = Worker::new(self.clone(), controller, connection, replies, v3);
        let expected = worker.expected.clone();
        let task = tokio::spawn(worker.run(messages));
        Link {
            incoming,
            outgoing,
            task,
            expected,
        }
    }
}

struct Incoming {
    send: SendStream,
    recv: RecvStream,
    revision: Revision,
    text: usize,
    png: usize,
}

enum JobResult {
    Sent(Revision, Result<()>),
    Received(Revision, Result<ClipboardItem>, bool),
    Written(Revision, Result<Option<u64>>),
    FilesCandidate(u64, Result<Option<Arc<dyn FileSelection>>>),
}

struct Jobs {
    send: Option<JoinHandle<()>>,
    receive: Option<JoinHandle<()>>,
    write: Option<JoinHandle<()>>,
    files_probe: Option<JoinHandle<()>>,
}

impl Jobs {
    fn cancel(&mut self) {
        for task in [
            &mut self.send,
            &mut self.receive,
            &mut self.write,
            &mut self.files_probe,
        ] {
            if let Some(task) = task.take() {
                task.abort();
            }
        }
    }
}

impl Drop for Jobs {
    fn drop(&mut self) {
        self.cancel();
    }
}

enum ClassifiedStream {
    Payload(Incoming),
    Files(SendStream, RecvStream),
}

struct Worker {
    state: State,
    controller: bool,
    connection: Connection,
    service: Service,
    replies: mpsc::Sender<Message>,
    // A watch value bounds queued payload and invalidates late native writes.
    expected: watch::Sender<Option<(Revision, bool)>>,
    jobs: Jobs,
    results: mpsc::Sender<JobResult>,
    result_rx: mpsc::Receiver<JobResult>,
    healthy: bool,
    queued: Option<Incoming>,
    headers: tokio::task::JoinSet<Option<ClassifiedStream>>,
    v3: bool,
    file: FileState,
    source: watch::Sender<files::Source>,
    target: watch::Sender<Option<FileRevision>>,
    file_server: Option<JoinHandle<()>>,
    file_reading: Arc<AtomicBool>,
    incoming_batch: Arc<AtomicU64>,
    outgoing_batch: Arc<AtomicU64>,
}

impl Worker {
    fn new(
        service: Service,
        controller: bool,
        connection: Connection,
        replies: mpsc::Sender<Message>,
        v3: bool,
    ) -> Self {
        let (results, result_rx) = mpsc::channel(8);
        Self {
            state: State::default(),
            controller,
            connection,
            service,
            replies,
            expected: watch::channel(None).0,
            jobs: Jobs {
                send: None,
                receive: None,
                write: None,
                files_probe: None,
            },
            results,
            result_rx,
            healthy: true,
            queued: None,
            headers: tokio::task::JoinSet::new(),
            v3,
            file: FileState::default(),
            source: watch::channel(None).0,
            target: watch::channel(None).0,
            file_server: None,
            file_reading: Arc::new(AtomicBool::new(false)),
            incoming_batch: Arc::new(AtomicU64::new(0)),
            outgoing_batch: Arc::new(AtomicU64::new(0)),
        }
    }

    fn report(&self) {
        (self.service.report)(if !self.state.local {
            ClipboardStatus::Off
        } else if !self.state.ready {
            ClipboardStatus::Waiting
        } else if self.healthy {
            ClipboardStatus::Active
        } else {
            ClipboardStatus::Failed
        });
        if let Some(report) = &self.service.report_files {
            report(if !self.state.local || !self.file.enabled {
                ClipboardFilesStatus::Off
            } else if !self.v3 {
                ClipboardFilesStatus::Unsupported
            } else if !self.file.ready {
                ClipboardFilesStatus::Waiting
            } else if self.file.failed {
                ClipboardFilesStatus::Failed
            } else if self.source.borrow().is_some()
                && self
                    .file_server
                    .as_ref()
                    .is_some_and(|task| !task.is_finished())
                && self.file_reading.load(Ordering::Relaxed)
            {
                ClipboardFilesStatus::Reading
            } else if self.target.borrow().is_some() {
                ClipboardFilesStatus::Paste
            } else {
                ClipboardFilesStatus::Ready
            });
        }
    }

    fn reset(&mut self) {
        self.expected.send_replace(None);
        self.jobs.cancel();
        self.queued = None;
        self.headers.abort_all();
        while self.result_rx.try_recv().is_ok() {}
        self.clear_file_generation();
        self.state.clear();
        self.healthy = true;
    }

    fn send(&self, message: Message) -> Result<()> {
        Ok(self.replies.try_send(message)?)
    }

    fn update_local(&mut self, enabled: bool) -> Result<()> {
        self.reset();
        self.state.local = enabled;
        self.send(Message::State(enabled))?;
        self.maybe_begin()?;
        self.report();
        Ok(())
    }

    fn maybe_begin(&mut self) -> Result<()> {
        if self.controller && self.state.local && self.state.peer && self.state.generation == 0 {
            let generation = self.state.latest_generation + 1;
            self.state
                .start(generation, self.service.platform.version().ok());
            self.send(Message::Begin(generation))?;
        }
        Ok(())
    }

    fn revoke_file(&mut self) {
        if self.source.borrow().is_some() {
            self.source.send_replace(None);
        }
        if self.target.borrow().is_some() {
            self.target.send_replace(None);
        }
        self.file.assigned = None;
        self.file.failed = false;
    }

    fn cancel_file_write(&mut self) {
        if self.target.borrow().is_some() {
            if let Some(task) = self.jobs.write.take() {
                task.abort();
            }
        }
    }

    fn clear_file_generation(&mut self) {
        self.cancel_file_write();
        self.revoke_file();
        self.file.generation = 0;
        self.file.ready = false;
        if self.file.pending.take().is_some() {
            self.state.pending = None;
        }
        if let Some(task) = self.jobs.files_probe.take() {
            task.abort();
        }
    }

    fn files_requested(&self) -> bool {
        self.v3 && self.state.ready && self.file.enabled && self.file.peer
    }

    fn maybe_begin_files(&mut self) -> Result<()> {
        if self.controller && self.files_requested() && self.file.generation == 0 {
            self.file.latest += 1;
            self.file.generation = self.file.latest;
            self.state.observed = self.service.platform.version().ok();
            self.send(Message::FileBegin(self.file.generation))?;
        }
        Ok(())
    }

    fn set_files_enabled(&mut self, enabled: bool) -> Result<()> {
        self.file.enabled = enabled;
        if self.v3 {
            if !enabled {
                self.clear_file_generation();
            }
            self.send(Message::FileState(enabled))?;
            self.maybe_begin_files()?;
        }
        Ok(())
    }

    fn accepts_kind(&self, kind: Option<ItemKind>, file_count: Option<u32>) -> bool {
        match (kind, file_count) {
            (None, None) => true,
            (Some(ItemKind::File), Some(count)) => {
                self.file.ready && (1..=MAX_FILES as u32).contains(&count)
            }
            _ => false,
        }
    }

    fn process(&mut self, message: Message) -> Result<()> {
        match message {
            Message::State(value) if self.state.peer != value => {
                self.reset();
                self.state.peer = value;
                self.maybe_begin()?;
            }
            Message::Begin(generation)
                if !self.controller
                    && self.state.local
                    && self.state.peer
                    && generation > self.state.latest_generation =>
            {
                self.reset();
                self.state
                    .start(generation, self.service.platform.version().ok());
                self.send(Message::Ready(generation))?;
            }
            Message::Ready(generation)
                if self.state.local
                    && self.state.peer
                    && !self.state.ready
                    && generation != 0
                    && generation == self.state.generation =>
            {
                self.state.ready = true;
                if self.controller {
                    self.send(Message::Ready(generation))?;
                }
                self.maybe_begin_files()?;
            }
            Message::FileState(enabled) if self.v3 && self.file.peer != enabled => {
                self.file.peer = enabled;
                if !enabled {
                    self.clear_file_generation();
                }
                self.maybe_begin_files()?;
            }
            Message::FileBegin(generation)
                if !self.controller && self.files_requested() && generation > self.file.latest =>
            {
                self.clear_file_generation();
                self.file.generation = generation;
                self.file.latest = generation;
                self.state.observed = self.service.platform.version().ok();
                self.send(Message::FileReady(generation))?;
            }
            Message::FileReady(generation)
                if self.files_requested()
                    && generation != 0
                    && generation == self.file.generation
                    && !self.file.ready =>
            {
                self.file.ready = true;
                if self.controller {
                    self.send(Message::FileReady(generation))?;
                }
            }
            Message::Offer {
                generation,
                sequence,
                kind,
                file_count,
            } if self.controller
                && self.state.ready
                && generation == self.state.generation
                && sequence > self.state.peer_sequence
                && self.accepts_kind(kind, file_count) =>
            {
                self.state.peer_sequence = sequence;
                let assignment = self.state.assign(sequence, false, file_count);
                self.send(assignment)?;
                self.apply_assignment(assignment);
            }
            assignment @ Message::Assign { .. } if !self.controller => {
                self.apply_assignment(assignment);
            }
            Message::Cancel(revision) if self.file.assigned == Some(revision) => {
                self.cancel_file_write();
                self.revoke_file();
            }
            Message::Cancel(revision)
                if self
                    .expected
                    .borrow()
                    .is_some_and(|(current, _)| current == revision) =>
            {
                self.expected.send_replace(None);
                self.jobs.cancel();
                self.queued = None;
                while self.result_rx.try_recv().is_ok() {}
            }
            _ => {}
        }
        self.report();
        Ok(())
    }

    fn check_clipboard(&mut self) -> Result<()> {
        if !self.state.ready {
            return Ok(());
        }
        let Ok(current) = self.service.platform.version() else {
            return Ok(());
        };
        let previous = self.state.observed;
        if previous.is_none() || previous == Some(current) {
            self.state.observed = Some(current);
            return Ok(());
        }
        if self.target.borrow().is_some() && self.service.platform.owns_files(current) {
            self.state.observed = Some(current);
            return Ok(());
        }
        let Ok(supports) = self.service.platform.supports(current) else {
            return Ok(());
        };
        self.state.observed = Some(current);
        if let Some(revision) = self.file.assigned {
            self.revoke_file();
            self.send(Message::Cancel(revision))?;
        }
        if let Some(task) = self.jobs.files_probe.take() {
            task.abort();
        }
        self.file.pending = None;
        self.expected.send_replace(None);
        self.state.pending = None;
        if !supports {
            if self.file.ready {
                let service = self.service.clone();
                let results = self.results.clone();
                self.jobs.files_probe = Some(tokio::spawn(async move {
                    let result = async {
                        let permit = service.io.clone().acquire_owned().await?;
                        tokio::task::spawn_blocking(move || {
                            let _permit = permit;
                            service.platform.read_files(current)
                        })
                        .await?
                    }
                    .await;
                    let _ = results
                        .send(JobResult::FilesCandidate(current, result))
                        .await;
                }));
            }
            return Ok(());
        }
        self.offer(current, None)
    }

    fn offer(&mut self, current: u64, count: Option<u32>) -> Result<()> {
        if let Some(task) = self.jobs.send.take() {
            task.abort();
        }
        let offer = self.state.offer(current, count);
        if self.controller {
            let assignment = self.state.assign(self.state.sequence, true, count);
            self.send(assignment)?;
            self.apply_assignment(assignment);
        } else {
            self.send(offer)?;
        }
        Ok(())
    }

    fn apply_assignment(&mut self, assignment: Message) {
        let Message::Assign {
            generation,
            sequence,
            version,
            controller,
            kind,
            file_count,
        } = assignment
        else {
            return;
        };
        let award = Award {
            revision: Revision {
                generation,
                version,
            },
            sequence,
            controller,
        };
        let local = award.controller == self.controller;
        if !self.accepts_kind(kind, file_count) || !self.state.accept(award) {
            return;
        }
        self.revoke_file();
        self.healthy = true;
        self.expected
            .send_replace(file_count.is_none().then_some((award.revision, local)));
        if let Some(task) = self.jobs.send.take() {
            task.abort();
        }
        if let Some(task) = self.jobs.write.take() {
            task.abort();
        }
        if let Some(count) = file_count {
            self.assign_files(award, local, count);
            return;
        }
        // An incoming stream can arrive ahead of the control-frame assignment.
        if local {
            if let Some((sequence, expected)) = self.state.pending {
                if sequence == award.sequence {
                    self.state.pending = None;
                    self.send_payload(award.revision, expected);
                }
            }
        }
    }

    fn assign_files(&mut self, award: Award, local: bool, count: u32) {
        let revision = FileRevision {
            generation: award.revision.generation,
            file_generation: self.file.generation,
            version: award.revision.version,
        };
        self.file.assigned = Some(award.revision);
        if local {
            if let Some((sequence, expected)) = self.state.pending {
                if sequence == award.sequence {
                    self.state.pending = None;
                    if let Some(selected) = self.file.pending.take() {
                        if selected.descriptions().len() == count as usize
                            && self.service.platform.version().ok() == Some(expected)
                        {
                            let platform = self.service.platform.clone();
                            self.source.send_replace(Some(files::AuthorizedSource {
                                revision,
                                selected,
                                current: Arc::new(move || {
                                    platform.version().ok() == Some(expected)
                                }),
                            }));
                        }
                    }
                }
            }
            return;
        }
        if self.state.pending.is_some() || self.jobs.files_probe.is_some() {
            return;
        }
        let Some(expected) = self.state.observed else {
            return;
        };
        self.target.send_replace(Some(revision));
        let remote = RemoteFiles::start(
            self.connection.clone(),
            revision,
            self.target.subscribe(),
            self.outgoing_batch.clone(),
            count as usize,
        );
        let service = self.service.clone();
        let results = self.results.clone();
        self.jobs.write = Some(tokio::spawn(async move {
            let result = async {
                let permit = service.io.clone().acquire_owned().await?;
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    if remote.authorized() {
                        service.platform.write_files(expected, remote)
                    } else {
                        Ok(None)
                    }
                })
                .await?
            }
            .await;
            let _ = results
                .send(JobResult::Written(award.revision, result))
                .await;
        }));
    }

    fn send_payload(&mut self, revision: Revision, version: u64) {
        let service = self.service.clone();
        let connection = self.connection.clone();
        let results = self.results.clone();
        let expected = self.expected.subscribe();
        let preference = *service.enabled.borrow();
        let enabled = service.enabled.clone();
        self.jobs.send = Some(tokio::spawn(async move {
            let result = async {
                let permit = service.io.clone().acquire_owned().await?;
                let item = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    service.platform.read(version)
                })
                .await??;
                if preference.0
                    && *enabled.borrow() == preference
                    && *expected.borrow() == Some((revision, true))
                {
                    let Some(mut item) = item else {
                        return Ok(());
                    };
                    item.retain_supported();
                    if !item.is_empty() {
                        timeout(TRANSFER_TIMEOUT, send_payload(&connection, revision, item))
                            .await??;
                    }
                }
                Ok(())
            }
            .await;
            let _ = results.send(JobResult::Sent(revision, result)).await;
        }));
    }

    fn read_stream_header(&mut self, send: SendStream, mut recv: RecvStream) {
        if !self.state.local || !self.state.peer || self.state.generation == 0 {
            return;
        }
        self.headers.spawn(async move {
            let marker = timeout(Duration::from_secs(2), recv.read_chunk(1, true))
                .await
                .ok()?
                .ok()??
                .bytes[0];
            if marker == file_wire::MARKER {
                return Some(ClassifiedStream::Files(send, recv));
            }
            if marker != DATA_STREAM {
                let _ = recv.stop(STOP.into());
                return None;
            }
            let Ok(Ok((revision, text, png))) =
                timeout(Duration::from_secs(2), read_header(&mut recv)).await
            else {
                let _ = recv.stop(STOP.into());
                return None;
            };
            Some(ClassifiedStream::Payload(Incoming {
                send,
                recv,
                revision,
                text,
                png,
            }))
        });
    }

    fn receive_payload(&mut self, incoming: Incoming) {
        if self.file.assigned == Some(incoming.revision)
            || incoming.revision.generation != self.state.generation
            || incoming.revision.version < self.state.version
            || incoming.revision.version <= self.state.received_version
        {
            return;
        }
        if self.jobs.receive.is_some() {
            if self
                .queued
                .as_ref()
                .is_none_or(|queued| queued.revision.version <= incoming.revision.version)
            {
                self.queued = Some(incoming);
            }
            return;
        }
        let expected = self.expected.subscribe();
        let results = self.results.clone();
        let platform = self.service.platform.clone();
        self.jobs.receive = Some(tokio::spawn(async move {
            let Incoming {
                mut send,
                mut recv,
                revision,
                text,
                png,
            } = incoming;
            let result = match timeout(
                TRANSFER_TIMEOUT,
                receive_payload(&mut recv, revision, text, png, expected, &*platform),
            )
            .await
            {
                Ok(result) => result,
                Err(error) => (Err(error.into()), false),
            };
            if result.0.is_err() {
                let _ = recv.stop(STOP.into());
                let _ = send.reset(STOP.into());
            } else {
                let _ = send.finish();
            }
            let _ = results
                .send(JobResult::Received(revision, result.0, result.1))
                .await;
        }));
    }

    fn write_payload(&mut self, revision: Revision, item: ClipboardItem) {
        let Some(version) = self.state.observed else {
            return;
        };
        let service = self.service.clone();
        let expected = self.expected.subscribe();
        let preference = *service.enabled.borrow();
        let results = self.results.clone();
        self.jobs.write = Some(tokio::spawn(async move {
            let result = async {
                let permit = service.io.clone().acquire_owned().await?;
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    service.platform.write_if(version, item, &|| {
                        preference.0
                            && *service.enabled.borrow() == preference
                            && *expected.borrow() == Some((revision, false))
                    })
                })
                .await?
            }
            .await;
            let _ = results.send(JobResult::Written(revision, result)).await;
        }));
    }

    fn finish_job(&mut self, result: JobResult) -> Result<()> {
        match result {
            JobResult::Sent(revision, result) => {
                if *self.expected.borrow() == Some((revision, true)) {
                    self.jobs.send = None;
                    self.healthy = result.is_ok();
                }
            }
            JobResult::Received(revision, result, cancelled) => {
                self.jobs.receive = None;
                if *self.expected.borrow() == Some((revision, false))
                    && revision.version > self.state.received_version
                {
                    match result {
                        Ok(item) if self.state.pending.is_none() => {
                            self.state.received_version = revision.version;
                            self.write_payload(revision, item);
                        }
                        Ok(_) => {}
                        Err(_) => {
                            self.healthy = cancelled;
                            self.send(Message::Cancel(revision))?;
                        }
                    }
                }
                if let Some(incoming) = self.queued.take() {
                    self.receive_payload(incoming);
                }
            }
            JobResult::FilesCandidate(version, result) => {
                if self.state.observed == Some(version)
                    && self.jobs.files_probe.take().is_some()
                    && self.file.ready
                    && self.service.platform.version().ok() == Some(version)
                {
                    match result {
                        Ok(Some(files))
                            if file_wire::validate_names(files.descriptions()).is_ok() =>
                        {
                            let count = files.descriptions().len() as u32;
                            self.file.pending = Some(files);
                            self.offer(version, Some(count))?;
                        }
                        Ok(None) => {}
                        _ => self.file.failed = true,
                    }
                }
            }
            JobResult::Written(revision, result) => {
                if *self.expected.borrow() == Some((revision, false))
                    || self.file.assigned == Some(revision) && self.target.borrow().is_some()
                {
                    self.jobs.write = None;
                    match result {
                        Ok(Some(version)) => self.state.observed = Some(version),
                        Ok(None) => {}
                        Err(_) if self.file.assigned == Some(revision) => {
                            self.target.send_replace(None);
                            self.file.failed = true;
                        }
                        Err(_) => self.healthy = false,
                    }
                }
            }
        }
        self.report();
        Ok(())
    }

    fn serve_file(&mut self, send: SendStream, recv: RecvStream) {
        let source = self.source.subscribe();
        let batches = self.incoming_batch.clone();
        let reading = Arc::new(AtomicBool::new(false));
        self.file_reading = reading.clone();
        self.file_server = Some(tokio::spawn(async move {
            let _ = files::serve(send, recv, source, batches, reading).await;
        }));
    }

    async fn run(mut self, mut messages: mpsc::Receiver<Message>) {
        let mut enabled = self.service.enabled.clone();
        let mut preference = *enabled.borrow_and_update();
        if self.update_local(preference.0).is_err() {
            return;
        }
        let mut file_enabled = self.service.files_enabled.clone();
        let mut file_preference = file_enabled.as_mut().map(|rx| *rx.borrow_and_update());
        if self
            .set_files_enabled(file_preference.is_some_and(|value| value.0))
            .is_err()
        {
            return;
        }
        let mut tick = interval(POLL);
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut pending_file = None;
        loop {
            if !self.file.ready {
                pending_file = None;
            }
            if self
                .file_server
                .as_ref()
                .is_none_or(JoinHandle::is_finished)
            {
                if let Some((send, recv)) = pending_file.take() {
                    self.serve_file(send, recv);
                }
            }
            let result = tokio::select! {
                biased;
                change = enabled.changed() => {
                    if change.is_err() { break; }
                    let current = *enabled.borrow_and_update();
                    let toggled_off_and_on = current.0 && preference.0;
                    preference = current;
                    if toggled_off_and_on && self.update_local(false).is_err() { break; }
                    self.update_local(current.0)
                }
                selected = file_preference_change(&mut file_enabled) => {
                    let Some(selected) = selected else {
                        file_enabled = None;
                        if self.file.enabled && self.set_files_enabled(false).is_err() { break; }
                        self.report();
                        continue;
                    };
                    if selected.0 && file_preference.is_some_and(|preference| preference.0)
                        && self.set_files_enabled(false).is_err()
                    {
                        break;
                    }
                    file_preference = Some(selected);
                    let result = self.set_files_enabled(selected.0);
                    self.report();
                    result
                }
                message = messages.recv() => {
                    let Some(message) = message else { break; };
                    self.process(message)
                }
                result = self.result_rx.recv() => {
                    let Some(result) = result else { break; };
                    self.finish_job(result)
                }
                header = self.headers.join_next(), if !self.headers.is_empty() => {
                    match header {
                        Some(Ok(Some(ClassifiedStream::Payload(incoming)))) => self.receive_payload(incoming),
                        Some(Ok(Some(ClassifiedStream::Files(send, recv))))
                            if self.v3 && self.file.ready =>
                        {
                            if self.file_server.as_ref().is_none_or(JoinHandle::is_finished) {
                                self.serve_file(send, recv);
                            } else if pending_file.is_none() {
                                // A new paste can arrive while a reset is unwinding the old stream.
                                pending_file = Some((send, recv));
                            }
                        }
                        _ => {}
                    }
                    Ok(())
                }
                stream = self.connection.accept_bi(), if self.headers.len() < 4 => {
                    let Ok((send, recv)) = stream else { break; };
                    self.read_stream_header(send, recv);
                    Ok(())
                }
                _ = tick.tick() => {
                    self.report();
                    if self.jobs.write.is_none() {
                        self.check_clipboard()
                    } else {
                        Ok(())
                    }
                }
            };
            if result.is_err() {
                self.reset();
                self.healthy = false;
                (self.service.report)(ClipboardStatus::Failed);
                break;
            }
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.expected.send_replace(None);
        self.revoke_file();
        if let Some(task) = self.file_server.take() {
            task.abort();
        }
    }
}

async fn file_preference_change(enabled: &mut Option<PreferenceReceiver>) -> Option<(bool, u64)> {
    let Some(enabled) = enabled else {
        return std::future::pending().await;
    };
    enabled.changed().await.ok()?;
    Some(*enabled.borrow_and_update())
}

fn header(revision: Revision, text: usize, png: usize) -> [u8; HEADER + 1] {
    let mut bytes = [0; HEADER + 1];
    bytes[0] = DATA_STREAM;
    bytes[1..9].copy_from_slice(&revision.generation.to_be_bytes());
    bytes[9..17].copy_from_slice(&revision.version.to_be_bytes());
    bytes[17..21].copy_from_slice(&(text as u32).to_be_bytes());
    bytes[21..].copy_from_slice(&(png as u32).to_be_bytes());
    bytes
}

async fn read_header(recv: &mut RecvStream) -> Result<(Revision, usize, usize)> {
    let mut bytes = [0; HEADER + 1];
    recv.read_exact(&mut bytes[1..]).await?;
    let generation = u64::from_be_bytes(bytes[1..9].try_into()?);
    let version = u64::from_be_bytes(bytes[9..17].try_into()?);
    let text = u32::from_be_bytes(bytes[17..21].try_into()?) as usize;
    let png = u32::from_be_bytes(bytes[21..].try_into()?) as usize;
    if generation == 0 || version == 0 || text > TEXT_LIMIT || png > PNG_LIMIT || text + png == 0 {
        return Err("剪贴板数据头无效。".into());
    }
    Ok((
        Revision {
            generation,
            version,
        },
        text,
        png,
    ))
}

async fn send_payload(
    connection: &Connection,
    revision: Revision,
    item: ClipboardItem,
) -> Result<()> {
    let (mut send, mut reverse) = connection.open_bi().await?;
    send.set_priority(-8)?;
    send.write_all(&header(revision, item.text.len(), item.png.len()))
        .await?;
    for data in [&item.text, &item.png] {
        for chunk in data.chunks(CHUNK) {
            send.write_all(chunk).await?;
            if data.len() > CHUNK {
                sleep(Duration::from_millis(1)).await;
            }
        }
    }
    send.finish()?;
    if send.stopped().await?.is_some() || reverse.read_chunk(1, true).await?.is_some() {
        return Err("对端未完成剪贴板传输。".into());
    }
    Ok(())
}

struct Progress<'a> {
    platform: &'a dyn ClipboardPlatform,
    visible: bool,
}

impl Drop for Progress<'_> {
    fn drop(&mut self) {
        if self.visible {
            self.platform.progress(None);
        }
    }
}

async fn receive_payload(
    recv: &mut RecvStream,
    revision: Revision,
    text: usize,
    png: usize,
    mut expected: watch::Receiver<Option<(Revision, bool)>>,
    platform: &dyn ClipboardPlatform,
) -> (Result<ClipboardItem>, bool) {
    let mut cancelled = false;
    let result = async {
        // Only allocate the body after the matching assignment arrives.
        timeout(Duration::from_secs(2), async {
            loop {
                let current = *expected.borrow_and_update();
                match current {
                    Some((r, false)) if r == revision => return Ok(()),
                    Some((r, _)) if r.generation == revision.generation && r.version < revision.version => {}
                    None => {}
                    _ => return Err::<(), Box<dyn std::error::Error + Send + Sync>>("旧剪贴板条目已失效。".into()),
                }
                expected.changed().await?;
            }
        }).await??;
        let start = Instant::now();
        let length = text + png;
        let mut item = ClipboardItem {
            text: Vec::with_capacity(text),
            png: Vec::with_capacity(png),
        };
        let mut progress = Progress { platform, visible: false };
        let mut timer = interval(Duration::from_millis(50));
        let mut received = 0;
        loop {
            tokio::select! {
                biased;
                change = expected.changed() => {
                    change?;
                    if *expected.borrow_and_update() != Some((revision, false)) {
                        return Err("旧剪贴板条目已失效。".into());
                    }
                }
                _ = timer.tick(), if png != 0 => {
                    if start.elapsed() >= Duration::from_millis(300) {
                        progress.visible = true;
                        cancelled = platform.progress(Some(ClipboardProgress { received, total: length }));
                        if cancelled {
                            return Err("已取消剪贴板传输。".into());
                        }
                    }
                }
                chunk = recv.read_chunk(CHUNK, true) => {
                    let Some(chunk) = chunk? else { break; };
                    received += chunk.bytes.len();
                    if received > length {
                        return Err("剪贴板数据比声明的长度更长。".into());
                    }
                    let text_bytes = (text - item.text.len()).min(chunk.bytes.len());
                    item.text.extend_from_slice(&chunk.bytes[..text_bytes]);
                    item.png.extend_from_slice(&chunk.bytes[text_bytes..]);
                }
            }
        }
        if received != length || std::str::from_utf8(&item.text).is_err()
            || (png != 0 && !valid_png_header(&item.png))
        {
            return Err("剪贴板内容无效或不完整。".into());
        }
        Ok(item)
    }.await;
    (result, cancelled)
}

#[cfg(test)]
pub(crate) mod tests;
