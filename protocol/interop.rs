use super::{Event, Gate, Size, ToController, ToReceiver};
use crate::input::Button;
use crate::{
    discovery::{Device, Packet},
    pairing::{self, Target},
    share_transport as wire,
    store::Identity,
    Role,
};
use std::{
    io::{BufRead, BufReader},
    net::{Ipv4Addr, SocketAddrV4},
    process::{Command, Stdio},
    time::Duration,
};
use tokio::sync::mpsc;

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires the native Swift fixture"]
async fn native_interop() {
    for dial in [true, false] {
        tokio::time::timeout(Duration::from_secs(14), exercise(dial))
            .await
            .unwrap();
    }
}
async fn exercise(dial: bool) {
    eprintln!("dial={dial}");
    let id = Identity::generate().unwrap();
    let local = Device {
        id: id.id,
        name: "Rust".into(),
        role: if dial { Role::Client } else { Role::Server },
    };
    let bind = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0);
    let endpoint = pairing::endpoint(&id, bind).unwrap();
    let reserve = || {
        std::net::UdpSocket::bind(bind)
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    };
    let port = if dial {
        endpoint.local_addr().unwrap().port()
    } else {
        reserve()
    };
    let input = reserve();
    let udp = tokio::net::UdpSocket::bind(bind).await.unwrap();
    let discovery = reserve();
    let mut child = Command::new(std::env::var("SWIFT_FIXTURE").unwrap())
        .args([
            if dial { "dial" } else { "listen" },
            &port.to_string(),
            &input.to_string(),
            &discovery.to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // Exercise import of an ephemeral v1 rcgen private key without touching user files.
    serde_json::to_writer(child.stdin.take().unwrap(), &Identity::generate().unwrap()).unwrap();
    let (tx, mut lines) = mpsc::channel(8);
    let stdout = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.blocking_send(line).is_err() {
                break;
            }
        }
    });
    assert_eq!(lines.recv().await.unwrap(), "udp");
    let query = Packet::encode(local.clone(), port, Some(input), true);
    udp.send_to(&query, (Ipv4Addr::LOCALHOST, discovery))
        .await
        .unwrap();
    let mut buf = [0; 1024];
    let (count, source) = udp.recv_from(&mut buf).await.unwrap();
    let (response, candidate) = Packet::parse(&buf[..count], source, id.id).unwrap();
    assert!(!response.query);
    assert_eq!(candidate.address.port(), port);
    assert_eq!(candidate.input_port, Some(input));
    let target = if dial {
        Target::Inbound(Box::new(endpoint.accept().await.unwrap()))
    } else {
        assert_eq!(lines.recv().await.unwrap(), "ready");
        Target::Outbound(endpoint, SocketAddrV4::new(Ipv4Addr::LOCALHOST, port), None)
    };
    let (tx, mut rx) = mpsc::channel(1);
    eprintln!("target");
    let pair = tokio::spawn(pairing::pair(target, local, tx, 1));
    if let Some(invite) = rx.recv().await {
        assert!(
            lines.recv().await.unwrap() == invite.code,
            "TLS exporter mismatch"
        );
        invite.decision.send(true).unwrap();
    }
    eprintln!("approved");
    let peer = pair.await.unwrap().unwrap();
    assert_eq!(lines.recv().await.unwrap(), "paired");
    assert_eq!(peer.id, candidate.id);
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, input);
    let offer_v2 = std::env::var("RUST_OFFER_INPUT_V2").as_deref() == Ok("1");
    let protocols: &[&[u8]] = if offer_v2 {
        &[b"mouse-keyboard/input/2", b"mouse-keyboard/input/1"]
    } else {
        &[b"mouse-keyboard/input/1"]
    };
    let mut channel = if dial {
        let listener = wire::listen_with_protocols(&id, addr, peer.fingerprint, protocols).unwrap();
        wire::accept(&listener).await.unwrap()
    } else {
        assert_eq!(lines.recv().await.unwrap(), "ready");
        let stranger = Identity::generate().unwrap();
        if let Ok(mut bad) =
            wire::dial_with_protocols(&stranger, bind, addr, peer.fingerprint, protocols).await
        {
            let _ = wire::write(&mut bad.send, &ToReceiver::Hello(id.id)).await;
            assert!(wire::read::<ToController>(&mut bad.recv).await.is_err());
        }
        wire::dial_with_protocols(&id, bind, addr, peer.fingerprint, protocols)
            .await
            .unwrap()
    };
    assert_eq!(
        channel.negotiated_protocol().as_deref(),
        Some(b"mouse-keyboard/input/1".as_slice())
    );
    let events = [
        Event::Move { x: 65535, y: 123 },
        Event::Key {
            code: 65,
            down: true,
        },
        Event::Button {
            button: Button::Left,
            down: true,
        },
        Event::Button {
            button: Button::Left,
            down: false,
        },
        Event::Scroll { x: -120, y: 240 },
        Event::Release,
    ];
    if dial {
        assert!(
            matches!(wire::read(&mut channel.recv).await.unwrap(),ToReceiver::Hello(uuid) if uuid==peer.id)
        );
        let mut welcome = serde_json::to_value(ToController::Welcome {
            id: id.id,
            size: Size {
                width: 1920,
                height: 1080,
            },
            gate: Gate {
                open: true,
                epoch: 7,
            },
            input_v2: None,
            input_v3: None,
        })
        .unwrap();
        if offer_v2 {
            welcome["Welcome"]["inputV2"] = serde_json::Value::Bool(true);
        }
        wire::write(&mut channel.send, &welcome).await.unwrap();
        for expected in events {
            assert!(
                matches!(wire::read(&mut channel.recv).await.unwrap(),ToReceiver::Input{epoch:7,event} if event==expected)
            );
        }
        wire::write(
            &mut channel.send,
            &ToController::Gate(Gate {
                open: false,
                epoch: 8,
            }),
        )
        .await
        .unwrap();
        wire::write(&mut channel.send, &ToController::Pulse)
            .await
            .unwrap();
    } else {
        wire::write(&mut channel.send, &ToReceiver::Hello(id.id))
            .await
            .unwrap();
        assert!(
            matches!(wire::read(&mut channel.recv).await.unwrap(),ToController::Welcome{id,gate:Gate{open:true,epoch:0},..} if id==peer.id)
        );
        wire::write(
            &mut channel.send,
            &ToReceiver::Input {
                epoch: 99,
                event: Event::Release,
            },
        )
        .await
        .unwrap();
        for event in events {
            wire::write(&mut channel.send, &ToReceiver::Input { epoch: 0, event })
                .await
                .unwrap();
        }
        wire::write(&mut channel.send, &ToReceiver::Pulse)
            .await
            .unwrap();
    }
    assert_eq!(lines.recv().await.unwrap(), "input");
    assert!(child.wait().unwrap().success());
}
#[tokio::test(flavor = "current_thread")]
#[ignore = "requires the production Swift clipboard fixture"]
async fn native_clipboard_interop() {
    let fixture = std::env::var("SWIFT_CLIPBOARD_FIXTURE").unwrap();
    for swift_dials in [true, false] {
        tokio::time::timeout(
            Duration::from_secs(20),
            exercise_clipboard(&fixture, swift_dials),
        )
        .await
        .unwrap_or_else(|_| panic!("clipboard interop timed out (Swift dials: {swift_dials})"));
    }
}

async fn exercise_clipboard(fixture: &str, swift_dials: bool) {
    use super::{Desired, Focus, Sharing};
    use crate::{
        clipboard::{tests::Board, ClipboardItem, ClipboardPlatform, ClipboardStatus},
        store::fingerprint,
        test_input::FakeInput,
        Peer,
    };
    use std::sync::Arc;
    use tokio::{sync::watch, time::sleep};

    const PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6,
        0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 144, 12, 216, 210, 0,
        0, 3, 65, 1, 158, 161, 153, 29, 148, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    const FROM_RUST: &str = "Rust 文本\nclipboard";
    const FROM_SWIFT: &str = "Swift 文本\nclipboard";

    struct ChildGuard(std::process::Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let rust = Arc::new(Identity::generate().unwrap());
    let swift = Identity::generate().unwrap();
    let peer = Peer {
        id: swift.id,
        name: "Swift clipboard fixture".into(),
        role: if swift_dials {
            Role::Server
        } else {
            Role::Client
        },
        fingerprint: fingerprint(&swift.cert()),
    };
    let board = Arc::new(Board::default());
    board.copy("before enable");
    let (enabled, settings) = watch::channel((false, 0));
    let (_focus, focus) = watch::channel(Focus::default());
    let service = Sharing::start(
        Arc::new(FakeInput::default()),
        rust.clone(),
        Ipv4Addr::LOCALHOST,
        focus,
        Some(board.clone()),
        (settings, watch::channel((false, 0)).1),
    )
    .unwrap();

    let port = if swift_dials {
        service.update(Desired {
            enabled: true,
            role: Role::Client,
            controller: Some(peer.clone()),
            ..Desired::default()
        });
        loop {
            if let Some(port) = service.report().port {
                break port;
            }
            sleep(Duration::from_millis(20)).await;
        }
    } else {
        std::net::UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    };
    let pin: String = fingerprint(&rust.cert())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let mut child = ChildGuard(
        Command::new(fixture)
            .args([
                "--clipboard-interop",
                if swift_dials { "dial" } else { "listen" },
                &port.to_string(),
                &rust.id.to_string(),
                &pin,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    serde_json::to_writer(child.0.stdin.take().unwrap(), &swift).unwrap();
    let (tx, mut events) = mpsc::channel(8);
    let stdout = child.0.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout)
            .lines()
            .map_while(std::result::Result::ok)
        {
            if tx.blocking_send(line).is_err() {
                break;
            }
        }
    });
    if !swift_dials {
        assert_eq!(events.recv().await.as_deref(), Some("ready"));
        service.update(Desired {
            enabled: true,
            role: Role::Server,
            target: Some((peer, SocketAddrV4::new(Ipv4Addr::LOCALHOST, port))),
            ..Desired::default()
        });
    }
    enabled.send_replace((true, 1));
    let mut prior = None;
    while service.report().clipboard != ClipboardStatus::Active {
        let state = service.report().state;
        if prior.as_ref() != Some(&state) {
            eprintln!("Rust clipboard fixture: {state:?}");
            prior = Some(state);
        }
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "Swift clipboard fixture exited before enabling: {:?}",
            service.report().state
        );
        sleep(Duration::from_millis(20)).await;
    }
    eprintln!("Rust clipboard fixture: active (Swift dials: {swift_dials})");
    assert_eq!(board.text(), "before enable");
    board.copy_item(ClipboardItem {
        text: FROM_RUST.as_bytes().to_vec(),
        png: PNG.to_vec(),
    });
    loop {
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "Swift clipboard fixture exited before replying: {:?}",
            service.report().state
        );
        let revision = board.version().unwrap();
        if let Some(item) = board.read(revision).unwrap() {
            if item.text == FROM_SWIFT.as_bytes() {
                assert!(crate::clipboard::valid_png_header(&item.png));
                break;
            }
        }
        sleep(Duration::from_millis(20)).await;
    }
    eprintln!("Rust clipboard fixture: received Swift payload");
    service.stop().await.unwrap();
    while let Some(event) = events.recv().await {
        if event == "passed" {
            assert!(child.0.wait().unwrap().success());
            eprintln!("Production Swift/Rust clipboard passed (Swift dials: {swift_dials})");
            return;
        }
    }
    panic!("Swift clipboard fixture did not complete teardown");
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires the production Swift v3 clipboard file fixture"]
async fn native_file_interop() {
    let fixture = std::env::var("SWIFT_CLIPBOARD_FIXTURE").unwrap();
    if let Some(destination) = std::env::var_os("MK_CLIPBOARD_FINDER_TEST") {
        tokio::time::timeout(
            Duration::from_secs(115),
            exercise_files(&fixture, true, Some(std::path::PathBuf::from(destination))),
        )
        .await
        .expect("Finder desktop test timed out");
        return;
    }
    for swift_dials in [true, false] {
        tokio::time::timeout(
            Duration::from_secs(25),
            exercise_files(&fixture, swift_dials, None),
        )
        .await
        .unwrap_or_else(|_| panic!("file interop timed out (Swift dials: {swift_dials})"));
    }
}

async fn exercise_files(
    fixture: &str,
    swift_dials: bool,
    finder_destination: Option<std::path::PathBuf>,
) {
    use super::{Desired, Focus, Sharing};
    use crate::{
        clipboard::{
            tests::{TestFileBoard, TestSelection},
            FileDescription, MAX_FILE_READ,
        },
        store::fingerprint,
        test_input::FakeInput,
        Peer,
    };
    use std::sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    };
    use tokio::{sync::watch, time::sleep};

    struct Child(std::process::Child);
    impl Drop for Child {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let rust = Arc::new(Identity::generate().unwrap());
    let swift = Identity::generate().unwrap();
    let peer = Peer {
        id: swift.id,
        name: "Swift file fixture".into(),
        role: if swift_dials {
            Role::Server
        } else {
            Role::Client
        },
        fingerprint: fingerprint(&swift.cert()),
    };
    let board = Arc::new(TestFileBoard::default());
    let (_clipboard, clipboard) = watch::channel((true, 0));
    let (_focus, focus) = watch::channel(Focus::default());
    let service = Sharing::start(
        Arc::new(FakeInput::default()),
        rust.clone(),
        Ipv4Addr::LOCALHOST,
        focus,
        Some(board.clone()),
        (clipboard.clone(), clipboard),
    )
    .unwrap();

    let port = if swift_dials {
        service.update(Desired {
            enabled: true,
            role: Role::Client,
            controller: Some(peer.clone()),
            ..Desired::default()
        });
        loop {
            if let Some(port) = service.report().port {
                break port;
            }
            sleep(Duration::from_millis(20)).await;
        }
    } else {
        std::net::UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    };
    let pin: String = fingerprint(&rust.cert())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let mut child = Child(
        Command::new(fixture)
            .args([
                "--clipboard-file-interop",
                if swift_dials { "dial" } else { "listen" },
                &port.to_string(),
                &rust.id.to_string(),
                &pin,
            ])
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../.."))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    serde_json::to_writer(child.0.stdin.take().unwrap(), &swift).unwrap();
    let stdout = child.0.stdout.take().unwrap();
    let (sender, mut events) = mpsc::channel(8);
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if sender.blocking_send(line).is_err() {
                break;
            }
        }
    });
    if !swift_dials {
        assert_eq!(events.recv().await.as_deref(), Some("ready"));
        service.update(Desired {
            enabled: true,
            role: Role::Server,
            target: Some((peer, SocketAddrV4::new(Ipv4Addr::LOCALHOST, port))),
            ..Desired::default()
        });
    }
    assert_eq!(events.recv().await.as_deref(), Some("file-ready"));

    let reads = Arc::new(AtomicU64::new(0));
    const TEST_BYTES: usize = 32 * 1024 * 1024;
    let length = if finder_destination.is_some() {
        512 * 1024 * 1024
    } else {
        TEST_BYTES as u64
    };
    board.copy(Arc::new(TestSelection {
        files: vec![
            FileDescription {
                name: "图.bin".into(),
                length,
            },
            FileDescription {
                name: "空.txt".into(),
                length: 0,
            },
        ],
        reads: reads.clone(),
        changed: AtomicBool::new(false),
    }));
    if let Some(destination) = finder_destination {
        assert_eq!(events.recv().await.as_deref(), Some("finder-ready"));
        eprintln!(
            "Finder clipboard ready in the desktop session. Paste into {}",
            destination.display()
        );
        // Finder/WebDAV can probe the URL before a paste. Wait for a sustained copy.
        while reads.load(Ordering::Relaxed) < 8 * 1024 * 1024 {
            sleep(Duration::from_millis(50)).await;
        }
        let mut previous = reads.load(Ordering::Relaxed);
        let mut last_read = tokio::time::Instant::now();
        loop {
            sleep(Duration::from_millis(50)).await;
            let bytes = reads.load(Ordering::Relaxed);
            assert!(
                bytes < length,
                "The source sent the entire file before Finder stopped"
            );
            if bytes != previous {
                previous = bytes;
                last_read = tokio::time::Instant::now();
            } else if last_read.elapsed() > Duration::from_secs(1) {
                break;
            }
        }
        assert!(
            !destination.join("图.bin").exists(),
            "Finder left a partial file"
        );
        eprintln!("Finder canceled the source after {previous} bytes. Paste again.");
        let file = destination.join("图.bin");
        while !std::fs::metadata(&file).is_ok_and(|info| info.len() == length) {
            sleep(Duration::from_millis(100)).await;
        }
        tokio::task::spawn_blocking(move || {
            use std::io::Read;
            let mut input = std::fs::File::open(file).unwrap();
            let mut bytes = [0; 64 * 1024];
            for _ in 0..length / bytes.len() as u64 {
                input.read_exact(&mut bytes).unwrap();
                assert!(bytes.iter().enumerate().all(|(i, byte)| *byte == i as u8));
            }
        })
        .await
        .unwrap();
        let total = reads.load(Ordering::Relaxed);
        assert!(
            total <= previous + length,
            "Finder retry made duplicate v3 reads"
        );
        eprintln!(
            "Finder retry verified {length} bytes ({total} source bytes across both pastes)."
        );
        service.stop().await.unwrap();
        assert_eq!(events.recv().await.as_deref(), Some("passed"));
        assert!(child.0.wait().unwrap().success());
        return;
    }
    assert_eq!(events.recv().await.as_deref(), Some("pasted"));
    assert_eq!(reads.load(Ordering::Relaxed), length);

    let remote = loop {
        if let Some(remote) = board.remote() {
            break remote;
        }
        assert!(child.0.try_wait().unwrap().is_none());
        sleep(Duration::from_millis(20)).await;
    };
    tokio::task::spawn_blocking(move || {
        let files = remote.describe().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "原件.bin");
        assert_eq!(files[0].length, TEST_BYTES as u64 + 1);
        let cancelled = remote.batch();
        let first = cancelled.open(0, None).unwrap();
        first.read(0, &mut [0; 1024]).unwrap();
        cancelled.cancel();
        assert!(first.read(1024, &mut [0]).is_err());
        let retry = remote.batch();
        retry.describe(true, None).unwrap();
        let data = retry.open(0, None).unwrap();
        let mut body = vec![0; TEST_BYTES + 1];
        let started = std::time::Instant::now();
        for (index, block) in body.chunks_mut(MAX_FILE_READ).enumerate() {
            data.read((index * MAX_FILE_READ) as u64, block).unwrap();
        }
        let rate = (body.len() as f64 / (1024.0 * 1024.0)) / started.elapsed().as_secs_f64();
        eprintln!("Swift → Rust core loopback {rate:.1} MiB/s");
        assert!(body
            .into_iter()
            .enumerate()
            .all(|(index, byte)| byte == (index * 3) as u8));
    })
    .await
    .unwrap();
    service.stop().await.unwrap();
    assert_eq!(events.recv().await.as_deref(), Some("passed"));
    assert!(child.0.wait().unwrap().success());
    eprintln!("Production Swift/Rust file clipboard passed (Swift dials: {swift_dials})");
}
