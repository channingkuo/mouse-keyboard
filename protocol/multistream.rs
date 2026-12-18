use super::*;
use quinn::ConnectionError;
use ring::digest::{Context, SHA256};
use std::{
    io::{BufRead, BufReader},
    net::Ipv4Addr,
    process::{Child, Command, Stdio},
    time::Instant,
};

const PROBE_ALPN: &[u8] = b"mouse-keyboard/input/2";
const CHUNK: usize = 64 * 1024;
const BODY: usize = 32 * 1024 * 1024;
const DATA: u8 = 0x44;
const CANCEL_SOURCE: u8 = 0x42;
const CANCEL_DESTINATION: u8 = 0x43;
const ACK: u8 = 0x41;
const CANCEL_CODE: u32 = 0x32;

struct Fixture(Child);

impl Fixture {
    fn lines(&mut self) -> tokio::sync::mpsc::Receiver<String> {
        let stdout = BufReader::new(self.0.stdout.take().unwrap());
        let (sender, lines) = tokio::sync::mpsc::channel(16);
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(std::result::Result::ok) {
                if sender.blocking_send(line).is_err() {
                    break;
                }
            }
        });
        lines
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn config(peer: &Identity) -> PinnedPeer {
    let provider = default_provider();
    PinnedPeer {
        fingerprint: fingerprint(&peer.cert()),
        signatures: provider.signature_verification_algorithms,
    }
}

fn probe_transport() -> Arc<TransportConfig> {
    let mut config = TransportConfig::default();
    config
        .max_concurrent_bidi_streams(8_u8.into())
        .max_concurrent_uni_streams(4_u8.into())
        .datagram_receive_buffer_size(None)
        .max_idle_timeout(Some(VarInt::from_u32(5000).into()))
        .stream_receive_window((256_u32 * 1024).into())
        .receive_window((2_u32 * 1024 * 1024).into())
        .send_window(2 * 1024 * 1024);
    Arc::new(config)
}

fn probe_server(bind: SocketAddrV4, local: &Identity, peer: &Identity) -> Endpoint {
    let mut tls = rustls::ServerConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
        .with_client_cert_verifier(Arc::new(config(peer)))
        .with_single_cert(vec![local.cert()], local.key())
        .unwrap();
    tls.alpn_protocols = vec![PROBE_ALPN.to_vec()];
    tls.send_tls13_tickets = 0;
    let mut server =
        quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls).unwrap()));
    server.transport_config(probe_transport()).migration(false);
    Endpoint::server(server, bind.into()).unwrap()
}

fn probe_client(bind: SocketAddrV4, local: &Identity, peer: &Identity) -> Endpoint {
    let mut tls = rustls::ClientConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(config(peer)))
        .with_client_auth_cert(vec![local.cert()], local.key())
        .unwrap();
    tls.alpn_protocols = vec![PROBE_ALPN.to_vec()];
    tls.resumption = rustls::client::Resumption::disabled();
    let mut client = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls).unwrap()));
    client.transport_config(probe_transport());
    let mut endpoint = Endpoint::client(bind.into()).unwrap();
    endpoint.set_default_client_config(client);
    endpoint
}

fn spawn_swift(swift_dials: bool, port: u16, local: &Identity, peer: &Identity) -> Fixture {
    let pin: String = fingerprint(&peer.cert())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let mut fixture = Fixture(
        Command::new(std::env::var("SWIFT_MULTISTREAM_FIXTURE").unwrap())
            .args([
                if swift_dials { "dial" } else { "listen" },
                &port.to_string(),
                "v2",
                &pin,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    serde_json::to_writer(fixture.0.stdin.take().unwrap(), local).unwrap();
    fixture
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires the Swift multistream fixture"]
async fn native_multistream() {
    let directions: &[bool] = match std::env::var("SWIFT_MULTISTREAM_DIRECTION").as_deref() {
        Ok("dial") => &[true],
        Ok("listen") => &[false],
        Err(std::env::VarError::NotPresent) => &[true, false],
        value => panic!("invalid SWIFT_MULTISTREAM_DIRECTION: {value:?}"),
    };
    for &swift_dials in directions {
        tokio::time::timeout(Duration::from_secs(35), exercise(swift_dials))
            .await
            .unwrap_or_else(|_| panic!("multistream timed out; Swift dial: {swift_dials}"));
    }
}

async fn exercise(swift_dials: bool) {
    let local = Identity::generate().unwrap();
    let swift = Identity::generate().unwrap();
    let bind = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0);
    let endpoint = if swift_dials {
        probe_server(bind, &local, &swift)
    } else {
        probe_client(bind, &local, &swift)
    };
    let port = if swift_dials {
        endpoint.local_addr().unwrap().port()
    } else {
        std::net::UdpSocket::bind(bind)
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    };
    let mut fixture = spawn_swift(swift_dials, port, &swift, &local);
    let mut lines = fixture.lines();
    let connection = if swift_dials {
        endpoint.accept().await.unwrap().await.unwrap()
    } else {
        assert_eq!(lines.recv().await.as_deref(), Some("ready"));
        endpoint
            .connect(
                SocketAddrV4::new(Ipv4Addr::LOCALHOST, port).into(),
                SERVER_NAME,
            )
            .unwrap()
            .await
            .unwrap()
    };
    let handshake = connection
        .handshake_data()
        .unwrap()
        .downcast::<quinn::crypto::rustls::HandshakeData>()
        .unwrap();
    assert_eq!(handshake.protocol.as_deref(), Some(PROBE_ALPN));
    let mut pending_streams = tokio::task::JoinSet::new();
    let (mut send, mut recv) = if swift_dials {
        let (marker, send, recv) = accept_tagged(&connection, &mut pending_streams).await;
        assert_eq!(marker, 0x49);
        (send, recv)
    } else {
        connection.open_bi().await.unwrap()
    };
    let control_id = send.id();
    let baseline = measure_control(&mut send, &mut recv, 25, None).await;
    send.write_all(&[0x53]).await.unwrap();
    let (finished, workload) = tokio::sync::watch::channel(false);
    let (loaded, ()) = tokio::join!(
        measure_control(&mut send, &mut recv, 100, Some(workload)),
        async {
            tokio::join!(
                async {
                    for kind in [DATA, CANCEL_DESTINATION, CANCEL_SOURCE] {
                        send_body(&connection, control_id, kind).await;
                    }
                },
                receive_bodies(&connection, control_id, &mut pending_streams),
            );
            finished.send(true).unwrap();
        },
    );
    eprintln!(
        "Swift dial={swift_dials}, control-stream round-trip probe P95 idle={:.2} ms loaded={:.2} ms, max loaded gap={:.2} ms, QUIC RTT={:.2} ms",
        baseline.0, loaded.0, loaded.1, connection.stats().path.rtt.as_secs_f64() * 1000.0,
    );
    send.write_all(&[0x50]).await.unwrap();
    expect_byte(&mut recv, 0x51).await;
    // Keep a sibling stream live across tunnel shutdown.
    let (mut parked_send, mut parked_recv) = connection.open_bi().await.unwrap();
    assert_ne!(parked_send.id(), control_id);
    parked_send.write_all(&[0x4f]).await.unwrap();
    expect_byte(&mut parked_recv, ACK).await;
    if swift_dials {
        let start = Instant::now();
        send.write_all(&[0x58]).await.unwrap();
        let end = tokio::time::timeout(Duration::from_millis(900), recv.read_chunk(CHUNK, true))
            .await
            .expect("Swift did not end the control stream within the existing input lease");
        assert!(matches!(end, Ok(None)), "expected control FIN, got {end:?}");
        let elapsed = start.elapsed();
        let sibling = tokio::time::timeout(
            Duration::from_millis(900),
            parked_recv.read_chunk(CHUNK, true),
        )
        .await
        .expect("Swift did not close a live sibling stream");
        assert!(
            matches!(sibling, Err(quinn::ReadError::Reset(code)) if code == CANCEL_CODE.into()),
            "expected a sibling reset, got {sibling:?}",
        );
        assert_eq!(lines.recv().await.as_deref(), Some("passed"));
        let closed = connection.closed().await;
        eprintln!(
            "Swift-initiated teardown: control FIN={elapsed:?}, Quinn tunnel termination={closed:?}",
        );
        assert!(matches!(
            closed,
            ConnectionError::ApplicationClosed(_)
                | ConnectionError::ConnectionClosed(_)
                | ConnectionError::TimedOut
        ));
    } else {
        send.write_all(&[0x59]).await.unwrap();
        expect_byte(&mut recv, ACK).await;
        connection.close(0x53_u32.into(), b"probe finished");
        assert_eq!(lines.recv().await.as_deref(), Some("passed"));
    }
    assert!(fixture.0.wait().unwrap().success());
}

type PendingStreams = tokio::task::JoinSet<Option<(u8, SendStream, RecvStream)>>;

// Network.framework can implicitly reserve a lower stream ID without
// delivering application bytes on it. Classify streams by their first byte.
async fn accept_tagged(
    connection: &Connection,
    streams: &mut PendingStreams,
) -> (u8, SendStream, RecvStream) {
    loop {
        tokio::select! {
            result = connection.accept_bi() => {
                let (send, mut recv) = result.unwrap();
                streams.spawn(async move {
                    let mut byte = [0];
                    recv.read_exact(&mut byte).await.ok()?;
                    Some((byte[0], send, recv))
                });
            }
            result = streams.join_next(), if !streams.is_empty() => {
                if let Some(stream) = result.unwrap().unwrap() {
                    return stream;
                }
            }
        }
    }
}

async fn expect_byte(recv: &mut RecvStream, expected: u8) {
    let mut byte = [0];
    recv.read_exact(&mut byte).await.unwrap();
    assert_eq!(byte[0], expected);
}

async fn measure_control(
    send: &mut SendStream,
    recv: &mut RecvStream,
    count: usize,
    workload: Option<tokio::sync::watch::Receiver<bool>>,
) -> (f64, f64) {
    let mut ticks = tokio::time::interval(Duration::from_millis(20));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut samples = Vec::with_capacity(count);
    let mut last_ack = Instant::now();
    let mut max_gap = 0.0_f64;
    let mut previous_pulse_ack = Instant::now();
    let mut next_pulse = previous_pulse_ack + Duration::from_millis(250);
    loop {
        ticks.tick().await;
        if workload
            .as_ref()
            .map_or(samples.len() >= count, |workload| *workload.borrow())
        {
            break;
        }
        let start = Instant::now();
        if start >= next_pulse {
            send.write_all(&[0x48]).await.unwrap();
            expect_byte(recv, 0x48).await;
            let ack = Instant::now();
            assert!(
                ack.duration_since(previous_pulse_ack) < Duration::from_millis(900),
                "control heartbeat missed the 900 ms lease",
            );
            previous_pulse_ack = ack;
            next_pulse += Duration::from_millis(250);
        }
        let start = Instant::now();
        send.write_all(&[0x50]).await.unwrap();
        expect_byte(recv, 0x51).await;
        let ack = Instant::now();
        max_gap = max_gap.max(ack.duration_since(last_ack).as_secs_f64() * 1000.0);
        last_ack = ack;
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    assert!(
        !samples.is_empty(),
        "no control samples while the probe was active"
    );
    samples.sort_by(f64::total_cmp);
    (samples[(samples.len() * 95).div_ceil(100) - 1], max_gap)
}

async fn send_body(connection: &Connection, control_id: quinn::StreamId, kind: u8) {
    let (mut send, mut recv) = connection.open_bi().await.unwrap();
    assert_ne!(send.id(), control_id);
    send.write_all(&[kind]).await.unwrap();
    if kind == DATA {
        let data: Vec<u8> = (0..CHUNK).map(|i| (i % 256) as u8).collect();
        for _ in 0..BODY / CHUNK {
            send.write_all(&data).await.unwrap();
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        send.finish().unwrap();
        expect_byte(&mut recv, ACK).await;
    } else if kind == CANCEL_DESTINATION {
        send.write_all(&[0]).await.unwrap();
        assert_eq!(send.stopped().await.unwrap(), Some(CANCEL_CODE.into()));
    } else {
        send.write_all(&[0]).await.unwrap();
        expect_byte(&mut recv, ACK).await;
        send.reset(CANCEL_CODE.into()).unwrap();
    }
}

async fn receive_bodies(
    connection: &Connection,
    control_id: quinn::StreamId,
    streams: &mut PendingStreams,
) {
    let mut seen = Vec::new();
    for _ in 0..3 {
        let (kind, mut send, mut recv) = accept_tagged(connection, streams).await;
        assert_ne!(recv.id(), control_id);
        assert!(!seen.contains(&kind));
        seen.push(kind);
        match kind {
            DATA => {
                let mut bytes = 0;
                let mut hash = Context::new(&SHA256);
                while let Some(chunk) = recv.read_chunk(CHUNK, true).await.unwrap_or_else(|error| {
                    panic!("Swift transfer failed after {bytes} bytes: {error}")
                }) {
                    bytes += chunk.bytes.len();
                    assert!(bytes <= BODY);
                    hash.update(&chunk.bytes);
                }
                assert_eq!(bytes, BODY);
                let reference: Vec<u8> = (0..CHUNK).map(|i| (i % 256) as u8).collect();
                let mut expected = Context::new(&SHA256);
                for _ in 0..BODY / CHUNK {
                    expected.update(&reference);
                }
                assert_eq!(hash.finish().as_ref(), expected.finish().as_ref());
                send.write_all(&[ACK]).await.unwrap();
                send.finish().unwrap();
            }
            CANCEL_DESTINATION => {
                expect_byte(&mut recv, 0).await;
                recv.stop(CANCEL_CODE.into()).unwrap();
                send.reset(CANCEL_CODE.into()).unwrap();
            }
            CANCEL_SOURCE => {
                expect_byte(&mut recv, 0).await;
                send.write_all(&[ACK]).await.unwrap();
                assert!(matches!(
                    recv.read_chunk(CHUNK, true).await,
                    Err(quinn::ReadError::Reset(code)) if code == CANCEL_CODE.into()
                ));
            }
            byte => panic!("unexpected stream type {byte:#04x}"),
        }
    }
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires the Swift multistream fixture"]
async fn native_multistream_rejects_wrong_pin() {
    let rust = Identity::generate().unwrap();
    let swift = Identity::generate().unwrap();
    let stranger = Identity::generate().unwrap();
    let bind = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0);

    let server = probe_server(bind, &rust, &stranger);
    let mut fixture = spawn_swift(true, server.local_addr().unwrap().port(), &swift, &rust);
    let _lines = fixture.lines();
    let incoming = tokio::time::timeout(Duration::from_secs(10), server.accept())
        .await
        .unwrap()
        .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(10), incoming)
        .await
        .unwrap();
    assert!(
        matches!(result, Err(ConnectionError::TransportError(_))),
        "{result:?}"
    );
    drop(fixture);

    let port = std::net::UdpSocket::bind(bind)
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut fixture = spawn_swift(false, port, &swift, &rust);
    let mut lines = fixture.lines();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), lines.recv())
            .await
            .unwrap()
            .as_deref(),
        Some("ready"),
    );
    let client = probe_client(bind, &rust, &stranger);
    let connection = client
        .connect(
            SocketAddrV4::new(Ipv4Addr::LOCALHOST, port).into(),
            SERVER_NAME,
        )
        .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(10), connection)
        .await
        .unwrap();
    assert!(
        matches!(result, Err(ConnectionError::TransportError(_))),
        "{result:?}"
    );
}
