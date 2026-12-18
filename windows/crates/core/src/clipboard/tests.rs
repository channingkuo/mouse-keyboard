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
    let a = Identity::generate().unwrap();
    let b = Identity::generate().unwrap();
    let bind = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0);
    let listener =
        wire::listen_with_protocols(&b, bind, fingerprint(&a.cert()), &[wire::INPUT_V2]).unwrap();
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, listener.local_addr().unwrap().port());
    let (a_channel, b_channel) = tokio::join!(
        wire::dial_with_protocols(&a, bind, addr, fingerprint(&b.cert()), &[wire::INPUT_V2]),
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
