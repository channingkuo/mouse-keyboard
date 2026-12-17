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
