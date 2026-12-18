//! Clipboard authorization, ordering and transfer for an authenticated input session.

use std::{sync::Arc, time::Duration};

use quinn::{Connection, RecvStream, SendStream};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{mpsc, watch, Semaphore},
    task::JoinHandle,
    time::{interval, sleep, timeout, Instant, MissedTickBehavior},
};

use crate::Result;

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

pub trait ClipboardPlatform: Send + Sync {
    fn version(&self) -> Result<u64>;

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
    Offer {
        generation: u64,
        sequence: u64,
    },
    Assign {
        generation: u64,
        sequence: u64,
        version: u64,
        controller: bool,
    },
    Cancel(Revision),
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

    fn offer(&mut self, observed: u64) -> Message {
        self.sequence += 1;
        self.pending = Some((self.sequence, observed));
        Message::Offer {
            generation: self.generation,
            sequence: self.sequence,
        }
    }

    fn assign(&self, sequence: u64, controller: bool) -> Message {
        Message::Assign {
            generation: self.generation,
            sequence,
            version: self.version + 1,
            controller,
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
    pub(crate) enabled: watch::Receiver<(bool, u64)>,
    pub(crate) report: Report,
    io: Arc<Semaphore>,
}

impl Service {
    pub(crate) fn new(
        platform: Arc<dyn ClipboardPlatform>,
        enabled: watch::Receiver<(bool, u64)>,
        report: Report,
    ) -> Self {
        Self {
            platform,
            enabled,
            report,
            io: Arc::new(Semaphore::new(1)),
        }
    }

    pub(crate) fn start(&self, controller: bool, connection: Connection) -> Link {
        let (incoming, messages) = mpsc::channel(16);
        let (replies, outgoing) = mpsc::channel(16);
        let worker = Worker::new(self.clone(), controller, connection, replies);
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
}

struct Jobs {
    send: Option<JoinHandle<()>>,
    receive: Option<JoinHandle<()>>,
    write: Option<JoinHandle<()>>,
}

impl Jobs {
    fn cancel(&mut self) {
        for task in [&mut self.send, &mut self.receive, &mut self.write] {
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
    headers: tokio::task::JoinSet<Option<Incoming>>,
}

impl Worker {
    fn new(
        service: Service,
        controller: bool,
        connection: Connection,
        replies: mpsc::Sender<Message>,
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
            },
            results,
            result_rx,
            healthy: true,
            queued: None,
            headers: tokio::task::JoinSet::new(),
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
    }

    fn reset(&mut self) {
        self.expected.send_replace(None);
        self.jobs.cancel();
        self.queued = None;
        self.headers.abort_all();
        while self.result_rx.try_recv().is_ok() {}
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
            }
            Message::Offer {
                generation,
                sequence,
            } if self.controller
                && self.state.ready
                && generation == self.state.generation
                && sequence > self.state.peer_sequence =>
            {
                self.state.peer_sequence = sequence;
                let assignment = self.state.assign(sequence, false);
                self.send(assignment)?;
                self.apply_assignment(assignment);
            }
            assignment @ Message::Assign { .. } if !self.controller => {
                self.apply_assignment(assignment);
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
        let Ok(supports) = self.service.platform.supports(current) else {
            return Ok(());
        };
        self.state.observed = Some(current);
        if !supports {
            self.expected.send_replace(None);
            self.state.pending = None;
            return Ok(());
        }
        self.expected.send_replace(None);
        if let Some(task) = self.jobs.send.take() {
            task.abort();
        }
        let offer = self.state.offer(current);
        if self.controller {
            let assignment = self.state.assign(self.state.sequence, true);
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
        if !self.state.accept(award) {
            return;
        }
        self.healthy = true;
        self.expected.send_replace(Some((award.revision, local)));
        if let Some(task) = self.jobs.send.take() {
            task.abort();
        }
        if let Some(task) = self.jobs.write.take() {
            task.abort();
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
            let Ok(Ok((revision, text, png))) =
                timeout(Duration::from_secs(2), read_header(&mut recv)).await
            else {
                let _ = recv.stop(STOP.into());
                return None;
            };
            Some(Incoming {
                send,
                recv,
                revision,
                text,
                png,
            })
        });
    }

    fn receive_payload(&mut self, incoming: Incoming) {
        if incoming.revision.generation != self.state.generation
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
            JobResult::Written(revision, result) => {
                if *self.expected.borrow() == Some((revision, false)) {
                    self.jobs.write = None;
                    match result {
                        Ok(Some(version)) => self.state.observed = Some(version),
                        Ok(None) => {}
                        Err(_) => self.healthy = false,
                    }
                }
            }
        }
        self.report();
        Ok(())
    }

    async fn run(mut self, mut messages: mpsc::Receiver<Message>) {
        let mut enabled = self.service.enabled.clone();
        let mut preference = *enabled.borrow_and_update();
        if self.update_local(preference.0).is_err() {
            return;
        }
        let mut tick = interval(POLL);
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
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
                message = messages.recv() => {
                    let Some(message) = message else { break; };
                    self.process(message)
                }
                result = self.result_rx.recv() => {
                    let Some(result) = result else { break; };
                    self.finish_job(result)
                }
                header = self.headers.join_next(), if !self.headers.is_empty() => {
                    if let Some(Ok(Some(incoming))) = header { self.receive_payload(incoming); }
                    Ok(())
                }
                stream = self.connection.accept_bi(), if self.headers.len() < 4 => {
                    let Ok((send, recv)) = stream else { break; };
                    self.read_stream_header(send, recv);
                    Ok(())
                }
                _ = tick.tick(), if self.jobs.write.is_none() => self.check_clipboard(),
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
    }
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
    recv.read_exact(&mut bytes).await?;
    let generation = u64::from_be_bytes(bytes[1..9].try_into()?);
    let version = u64::from_be_bytes(bytes[9..17].try_into()?);
    let text = u32::from_be_bytes(bytes[17..21].try_into()?) as usize;
    let png = u32::from_be_bytes(bytes[21..].try_into()?) as usize;
    if bytes[0] != DATA_STREAM
        || generation == 0
        || version == 0
        || text > TEXT_LIMIT
        || png > PNG_LIMIT
        || text + png == 0
    {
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
