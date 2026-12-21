use super::*;
use crate::{
    share_transport as wire,
    store::{fingerprint, Identity},
};
use std::{
    net::{Ipv4Addr, SocketAddrV4},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};

#[derive(Default)]
pub(crate) struct Board(Mutex<(u64, ClipboardItem)>, AtomicBool, AtomicBool);

impl Board {
    pub(crate) fn copy(&self, text: &str) {
        self.copy_item(ClipboardItem {
            text: text.as_bytes().to_vec(),
            png: Vec::new(),
        });
    }

    pub(crate) fn copy_item(&self, item: ClipboardItem) {
        let mut state = self.0.lock().unwrap();
        state.0 += 1;
        state.1 = item;
    }

    pub(crate) fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().1.text.clone()).unwrap()
    }
}

impl ClipboardPlatform for Board {
    fn version(&self) -> Result<u64> {
        Ok(self.0.lock().unwrap().0)
    }

    fn read(&self, expected: u64) -> Result<Option<ClipboardItem>> {
        let state = self.0.lock().unwrap();
        Ok((state.0 == expected).then(|| ClipboardItem {
            text: state.1.text.clone(),
            png: state.1.png.clone(),
        }))
    }

    fn write(&self, expected: u64, item: ClipboardItem) -> Result<Option<u64>> {
        let mut state = self.0.lock().unwrap();
        if state.0 != expected {
            return Ok(None);
        }
        state.0 += 1;
        state.1 = item;
        Ok(Some(state.0))
    }
    fn progress(&self, value: Option<ClipboardProgress>) -> bool {
        self.2.store(value.is_some(), Ordering::Release);
        value.is_some() && self.1.load(Ordering::Acquire)
    }
}

async fn until(condition: impl Fn() -> bool) {
    timeout(Duration::from_secs(5), async {
        while !condition() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("clipboard test did not reach the expected state");
}

#[tokio::test]
async fn requires_both_preferences_and_transfers_only_new_copies_without_echo() {
    let (a_channel, b_channel) = connect().await;
    let a = Arc::new(Board::default());
    let b = Arc::new(Board::default());
    a.copy("A initial");
    b.copy("B initial");
    let (a_enabled, a_rx) = watch::channel((false, 0));
    let (b_enabled, b_rx) = watch::channel((false, 0));
    let (a_status, a_status_rx) = watch::channel(ClipboardStatus::Off);
    let (b_status, b_status_rx) = watch::channel(ClipboardStatus::Off);
    let mut a_link = Service::new(
        a.clone(),
        a_rx,
        Arc::new(move |status| {
            a_status.send_replace(status);
        }),
    )
    .start(true, a_channel.connection.clone());
    let mut b_link = Service::new(
        b.clone(),
        b_rx,
        Arc::new(move |status| {
            b_status.send_replace(status);
        }),
    )
    .start(false, b_channel.connection.clone());
    let bridge = tokio::spawn(async move {
        loop {
            tokio::select! {
                message = a_link.outgoing.recv() => {
                    let Some(message) = message else { break; };
                    // Deliberately allow body bytes to reach the peer before its assignment.
                    if matches!(message, Message::Assign { controller: true, .. }) {
                        sleep(Duration::from_millis(150)).await;
                    }
                    b_link.incoming.send(message).await.unwrap();
                }
                message = b_link.outgoing.recv() => {
                    let Some(message) = message else { break; };
                    a_link.incoming.send(message).await.unwrap();
                }
            }
        }
    });

    a_enabled.send_replace((true, 1));
    until(|| *a_status_rx.borrow() == ClipboardStatus::Waiting).await;
    a.copy("A unilateral");
    sleep(POLL * 2).await;
    assert_eq!(b.text(), "B initial");

    b_enabled.send_replace((true, 1));
    until(|| {
        *a_status_rx.borrow() == ClipboardStatus::Active
            && *b_status_rx.borrow() == ClipboardStatus::Active
    })
    .await;
    assert_eq!(b.text(), "B initial");
    a.copy("跨屏\nclipboard");
    until(|| b.text() == "跨屏\nclipboard").await;
    let applied = b.version().unwrap();
    b.copy("reverse");
    until(|| a.text() == "reverse").await;
    sleep(POLL * 3).await;
    assert_eq!(b.version().unwrap(), applied + 1);

    b_enabled.send_replace((false, 2));
    until(|| *a_status_rx.borrow() == ClipboardStatus::Waiting).await;
    a.copy("paused");
    b_enabled.send_replace((true, 3));
    until(|| {
        *a_status_rx.borrow() == ClipboardStatus::Active
            && *b_status_rx.borrow() == ClipboardStatus::Active
    })
    .await;
    assert_eq!(b.text(), "reverse");
    a.copy("resumed");
    until(|| b.text() == "resumed").await;
    bridge.abort();
}

#[test]
fn rejects_invalid_image_dimensions_and_stale_revisions() {
    let mut png = [0; 33];
    png[..16].copy_from_slice(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR");
    png[16..20].copy_from_slice(&8192_u32.to_be_bytes());
    png[20..24].copy_from_slice(&1024_u32.to_be_bytes());
    assert!(valid_png_header(&png));
    png[20..24].copy_from_slice(&1025_u32.to_be_bytes());
    assert!(!valid_png_header(&png));
    assert!(!valid_png_header(&png[..24]));

    let mut state = State::default();
    state.start(3, Some(0));
    state.ready = true;
    let revision = |generation, version| Award {
        revision: Revision {
            generation,
            version,
        },
        sequence: 1,
        controller: true,
    };
    assert!(state.accept(revision(3, 2)));
    assert!(!state.accept(revision(3, 1)));
    assert!(!state.accept(revision(2, 3)));
}

async fn connect() -> (wire::Channel, wire::Channel) {
    connect_protocol(wire::INPUT_V2).await
}

async fn connect_protocol(protocol: &[u8]) -> (wire::Channel, wire::Channel) {
    let a = Identity::generate().unwrap();
    let b = Identity::generate().unwrap();
    let bind = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0);
    let listener =
        wire::listen_with_protocols(&b, bind, fingerprint(&a.cert()), &[protocol]).unwrap();
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, listener.local_addr().unwrap().port());
    let protocols = [protocol];
    let (a_channel, b_channel) = tokio::join!(
        wire::dial_with_protocols(&a, bind, addr, fingerprint(&b.cert()), &protocols),
        wire::accept(&listener),
    );
    let a_channel = a_channel.unwrap();
    let b_channel = b_channel.unwrap();
    (a_channel, b_channel)
}

#[tokio::test]
async fn ignores_truncated_oversized_and_superseded_payloads() {
    let (source, target) = connect().await;
    let board = Arc::new(Board::default());
    board.copy("keep existing");
    let (_enabled, gate) = watch::channel((true, 1));
    let mut link =
        Service::new(board.clone(), gate, Arc::new(|_| {})).start(false, target.connection.clone());
    let generation = 9;
    link.incoming.send(Message::State(true)).await.unwrap();
    link.incoming
        .send(Message::Begin(generation))
        .await
        .unwrap();
    assert_eq!(link.outgoing.recv().await, Some(Message::State(true)));
    assert_eq!(link.outgoing.recv().await, Some(Message::Ready(generation)));
    link.incoming
        .send(Message::Ready(generation))
        .await
        .unwrap();

    let assignment = |version| Message::Assign {
        generation,
        sequence: version,
        version,
        controller: true,
        kind: None,
        file_count: None,
    };
    let revision = |version| Revision {
        generation,
        version,
    };

    link.incoming.send(assignment(1)).await.unwrap();
    let (mut malformed, _) = source.connection.open_bi().await.unwrap();
    malformed
        .write_all(&header(revision(1), TEXT_LIMIT + 1, 0))
        .await
        .unwrap();
    malformed.finish().unwrap();
    let _ = malformed.stopped().await.unwrap();
    assert_eq!(board.text(), "keep existing");

    link.incoming.send(assignment(2)).await.unwrap();
    let (mut truncated, _) = source.connection.open_bi().await.unwrap();
    truncated
        .write_all(&header(revision(2), 8, 0))
        .await
        .unwrap();
    truncated.write_all(b"bad").await.unwrap();
    truncated.finish().unwrap();
    assert_eq!(
        timeout(Duration::from_secs(2), link.outgoing.recv())
            .await
            .unwrap(),
        Some(Message::Cancel(revision(2))),
    );
    assert_eq!(board.text(), "keep existing");

    link.incoming.send(assignment(3)).await.unwrap();
    let (mut slow, _) = source.connection.open_bi().await.unwrap();
    slow.write_all(&header(revision(3), 0, 4096)).await.unwrap();
    slow.write_all(b"image in transit").await.unwrap();
    sleep(Duration::from_millis(120)).await;
    link.incoming.send(assignment(4)).await.unwrap();
    send_payload(
        &source.connection,
        revision(4),
        ClipboardItem {
            text: b"new copy".to_vec(),
            png: Vec::new(),
        },
    )
    .await
    .unwrap();
    until(|| board.text() == "new copy").await;
    assert!(slow.stopped().await.unwrap().is_some());
    let written_version = board.version().unwrap();
    let _ = send_payload(
        &source.connection,
        revision(4),
        ClipboardItem {
            text: b"repeated payload".to_vec(),
            png: Vec::new(),
        },
    )
    .await;
    sleep(POLL * 2).await;
    assert_eq!(board.version().unwrap(), written_version);
    assert_eq!(board.text(), "new copy");
}

#[tokio::test]
async fn progress_can_cancel_an_inflight_image_without_writing() {
    let (source, target) = connect().await;
    let board = Arc::new(Board::default());
    board.copy("unchanged");
    let (_enabled, gate) = watch::channel((true, 1));
    let link =
        Service::new(board.clone(), gate, Arc::new(|_| {})).start(false, target.connection.clone());
    let revision = Revision {
        generation: 4,
        version: 1,
    };
    for message in [
        Message::State(true),
        Message::Begin(revision.generation),
        Message::Ready(revision.generation),
        Message::Assign {
            generation: revision.generation,
            sequence: 1,
            version: revision.version,
            controller: true,
            kind: None,
            file_count: None,
        },
    ] {
        link.incoming.send(message).await.unwrap();
    }
    let (mut send, _reverse) = source.connection.open_bi().await.unwrap();
    send.write_all(&header(revision, 0, PNG_LIMIT))
        .await
        .unwrap();
    send.write_all(b"incomplete PNG").await.unwrap();

    until(|| board.2.load(Ordering::Acquire)).await;
    board.1.store(true, Ordering::Release);
    assert_eq!(
        timeout(Duration::from_secs(2), send.stopped())
            .await
            .unwrap()
            .unwrap(),
        Some(STOP.into()),
    );
    until(|| !board.2.load(Ordering::Acquire)).await;
    assert_eq!(board.text(), "unchanged");
    assert_eq!(board.version().unwrap(), 1);
}

pub(crate) struct TestSelection {
    pub files: Vec<FileDescription>,
    pub reads: Arc<AtomicU64>,
    pub changed: AtomicBool,
}

impl FileSelection for TestSelection {
    fn descriptions(&self) -> &[FileDescription] {
        &self.files
    }

    fn read(&self, index: usize, offset: u64, length: usize) -> std::result::Result<Vec<u8>, u8> {
        if self.changed.load(Ordering::Acquire) {
            return Err(3);
        }
        self.reads.fetch_add(length as u64, Ordering::Relaxed);
        Ok((offset..offset + length as u64)
            .map(|offset| (offset as usize + index) as u8)
            .collect())
    }
}

#[derive(Default)]
struct TestFileBoardState {
    sequence: u64,
    selected: Option<Arc<TestSelection>>,
    remote: Option<Arc<RemoteFiles>>,
}

#[derive(Default)]
pub(crate) struct TestFileBoard {
    state: Mutex<TestFileBoardState>,
}

impl TestFileBoard {
    pub(crate) fn copy(&self, selection: Arc<TestSelection>) {
        let mut state = self.state.lock().unwrap();
        state.sequence += 1;
        state.selected = Some(selection);
        state.remote = None;
    }

    pub(crate) fn remote(&self) -> Option<Arc<RemoteFiles>> {
        self.state.lock().unwrap().remote.clone()
    }
}

impl ClipboardPlatform for TestFileBoard {
    fn version(&self) -> Result<u64> {
        Ok(self.state.lock().unwrap().sequence)
    }

    fn supports_files(&self) -> bool {
        true
    }

    fn supports(&self, _: u64) -> Result<bool> {
        Ok(false)
    }

    fn read_files(&self, expected: u64) -> Result<Option<Arc<dyn FileSelection>>> {
        let state = self.state.lock().unwrap();
        if state.sequence != expected {
            return Ok(None);
        }
        Ok(state
            .selected
            .clone()
            .map(|selection| selection as Arc<dyn FileSelection>))
    }

    fn write_files(&self, expected: u64, remote: Arc<RemoteFiles>) -> Result<Option<u64>> {
        let mut state = self.state.lock().unwrap();
        if state.sequence != expected || !remote.authorized() {
            return Ok(None);
        }
        state.sequence += 1;
        state.selected = None;
        state.remote = Some(remote);
        Ok(Some(state.sequence))
    }

    fn read(&self, _: u64) -> Result<Option<ClipboardItem>> {
        Ok(None)
    }

    fn write(&self, _: u64, _: ClipboardItem) -> Result<Option<u64>> {
        Ok(None)
    }
}

#[tokio::test]
async fn v3_file_generations_order_and_revoke_lazy_batches_in_both_directions() {
    let (a_channel, b_channel) = connect_protocol(wire::INPUT_V3).await;
    assert!(a_channel.v3 && b_channel.v3);
    let a = Arc::new(TestFileBoard::default());
    let b = Arc::new(TestFileBoard::default());
    let (_ordinary, ordinary) = watch::channel((true, 0));
    let (a_files, a_preference) = watch::channel((true, 0));
    let (b_files, b_preference) = watch::channel((false, 0));
    let mut a_service = Service::new(a.clone(), ordinary.clone(), Arc::new(|_| {}));
    let mut b_service = Service::new(b.clone(), ordinary, Arc::new(|_| {}));
    a_service.files_enabled = Some(a_preference);
    b_service.files_enabled = Some(b_preference);
    let mut a_link = a_service.start_protocol(true, a_channel.connection.clone(), true);
    let mut b_link = b_service.start_protocol(false, b_channel.connection.clone(), true);
    let (ready, ready_rx) = watch::channel(0);
    let bridge = tokio::spawn(async move {
        loop {
            tokio::select! {
                message = a_link.outgoing.recv() => {
                    let Some(message) = message else { break; };
                    b_link.incoming.send(message).await.unwrap();
                    if let Message::FileReady(generation) = message { ready.send_replace(generation); }
                }
                message = b_link.outgoing.recv() => {
                    let Some(message) = message else { break; };
                    a_link.incoming.send(message).await.unwrap();
                }
            }
        }
    });
    let reads = Arc::new(AtomicU64::new(0));
    let selection = Arc::new(TestSelection {
        files: vec![
            FileDescription {
                name: "图.bin".into(),
                length: 300_000,
            },
            FileDescription {
                name: "空.txt".into(),
                length: 0,
            },
        ],
        reads: reads.clone(),
        changed: AtomicBool::new(false),
    });

    a.copy(selection.clone());
    sleep(POLL * 3).await;
    assert!(b.remote().is_none());
    b_files.send_replace((true, 1));
    until(|| *ready_rx.borrow() == 1).await;
    assert!(b.remote().is_none());
    for (source, target) in [(&a, &b), (&b, &a)] {
        source.copy(selection.clone());
        until(|| target.remote().is_some_and(|remote| remote.authorized())).await;
        let remote = target.remote().unwrap();
        let sent = reads.load(Ordering::Relaxed);
        let verify = remote.clone();
        tokio::task::spawn_blocking(move || {
            assert_eq!(verify.describe().unwrap()[1].length, 0);
            // Stat and opening multiple streams do not read a byte of either file.
            let first = verify.open(0).unwrap();
            let second = verify.open(1).unwrap();
            assert_eq!(first.description().length, 300_000);
            assert_eq!(second.description().name, "空.txt");
        })
        .await
        .unwrap();
        assert_eq!(reads.load(Ordering::Relaxed), sent);
        for offset in [128, 257] {
            let verify = remote.clone();
            tokio::task::spawn_blocking(move || {
                let stream = verify.open(0).unwrap();
                let mut content = [0; 16];
                stream.read(offset, &mut content).unwrap();
                assert_eq!(content[0], offset as u8);
                assert_eq!(content[15], (offset + 15) as u8);
                assert!(stream.read(300_000, &mut content).is_err());
            })
            .await
            .unwrap();
            sleep(POLL * 3).await;
        }
        assert_eq!(reads.load(Ordering::Relaxed), sent + 32);
    }

    let stale = a.remote().unwrap();
    a_files.send_replace((false, 1));
    until(|| !stale.authorized()).await;
    assert!(stale.describe().is_err());
    a_files.send_replace((true, 2));
    until(|| *ready_rx.borrow() == 2).await;
    assert!(!stale.authorized());
    b.copy(selection.clone());
    until(|| a.remote().is_some_and(|remote| remote.authorized())).await;
    let last = a.remote().unwrap();
    let remote = last.clone();
    tokio::task::spawn_blocking(move || {
        assert_eq!(remote.describe().unwrap()[1].length, 0);
        selection.changed.store(true, Ordering::Release);
        assert!(remote.refresh_descriptions().is_err());
    })
    .await
    .unwrap();
    bridge.abort();
    until(|| !last.authorized()).await;
}

#[tokio::test]
async fn cancelling_a_file_paste_interrupts_a_pending_read_and_allows_a_retry() {
    use super::file_wire as file;
    use tokio::sync::oneshot;

    let deadline = Duration::from_secs(2);
    let (consumer, producer) = connect_protocol(wire::INPUT_V3).await;
    let revision = file::FileRevision {
        generation: 1,
        file_generation: 1,
        version: 1,
    };
    let (_authorization, current) = watch::channel(Some(revision));
    let remote = RemoteFiles::start(consumer.connection, revision, current, Arc::default(), 1);
    let manifest = file::encode_manifest(&[FileDescription {
        name: "large.bin".into(),
        length: 512 * 1024 * 1024,
    }])
    .unwrap();
    let (pending, read_started) = oneshot::channel();
    let peer = tokio::spawn(async move {
        let (mut send, mut recv) = producer.connection.accept_bi().await.unwrap();
        let mut header = [0; file::STREAM_HEADER];
        recv.read_exact(&mut header).await.unwrap();
        assert_eq!(file::parse_header(&header).unwrap(), (revision, 1));
        let (sequence, kind, _) = file::read_frame(&mut recv, 16).await.unwrap().unwrap();
        assert_eq!(kind, file::DESCRIBE);
        let mut reply = vec![0];
        reply.extend(manifest);
        send.write_all(&file::encode_frame(sequence, kind, &reply))
            .await
            .unwrap();

        for start in (0..super::MAX_FILE_READ).step_by(file::MAX_RANGE) {
            let (sequence, kind, request) = file::read_frame(&mut recv, 16).await.unwrap().unwrap();
            assert_eq!(kind, file::READ);
            assert_eq!(sequence, 2 + (start / file::MAX_RANGE) as u64);
            assert_eq!(&request[4..12], &(start as u64).to_be_bytes());
            assert_eq!(&request[12..], &(file::MAX_RANGE as u32).to_be_bytes());
        }
        pending.send(()).unwrap();
        assert!(file::read_frame(&mut recv, 16).await.unwrap().is_none());
        // Keep the response pending after the peer stops requesting ranges.
        // The local read must wake before we time out and stop the receive half.
        assert_eq!(send.stopped().await.unwrap(), Some(0x32u8.into()));

        let (mut send, mut recv) = producer.connection.accept_bi().await.unwrap();
        recv.read_exact(&mut header).await.unwrap();
        assert_eq!(file::parse_header(&header).unwrap(), (revision, 2));
        let (sequence, kind, _) = file::read_frame(&mut recv, 16).await.unwrap().unwrap();
        assert_eq!(kind, file::READ);
        send.write_all(&file::encode_frame(sequence, kind, &[0, 42]))
            .await
            .unwrap();
        assert!(file::read_frame(&mut recv, 16).await.unwrap().is_none());
        send.finish().unwrap();
    });

    let first = remote.batch();
    let reader = first.clone();
    let blocked = tokio::task::spawn_blocking(move || {
        let stream = reader.open(0, None).unwrap();
        assert!(stream.read(0, &mut vec![0; super::MAX_FILE_READ]).is_err());
        assert!(stream.read(0, &mut [0]).is_err());
    });
    timeout(deadline, read_started).await.unwrap().unwrap();
    first.cancel();
    timeout(deadline, blocked).await.unwrap().unwrap();
    assert!(first.cancelled());
    assert!(remote.authorized());

    let retry = remote.batch();
    first.cancel();
    let copied = tokio::task::spawn_blocking(move || {
        let stream = retry.open(0, None).unwrap();
        let mut bytes = [0];
        stream.read(0, &mut bytes).unwrap();
        assert_eq!(bytes, [42]);
    });
    timeout(deadline * 2, copied).await.unwrap().unwrap();
    timeout(deadline, peer).await.unwrap().unwrap();
}
