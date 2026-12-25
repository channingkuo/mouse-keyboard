use std::{
    net::{SocketAddr, SocketAddrV4},
    sync::Arc,
    time::Duration,
};

use quinn::{
    crypto::rustls::{QuicClientConfig, QuicServerConfig},
    Connection, Endpoint, RecvStream, SendStream, TransportConfig, VarInt,
};
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{
        ring::default_provider, verify_tls12_signature, verify_tls13_signature,
        WebPkiSupportedAlgorithms,
    },
    pki_types::{CertificateDer, ServerName, UnixTime},
    server::{
        danger::{ClientCertVerified, ClientCertVerifier},
        NoServerSessionStorage,
    },
    CertificateError, DigitallySignedStruct, DistinguishedName, Error as TlsError, SignatureScheme,
};
use serde::{de::DeserializeOwned, Serialize};

use crate::{
    discovery::local_ip,
    pairing::SERVER_NAME,
    store::{fingerprint, Identity},
    Result,
};

pub(crate) const INPUT_V1: &[u8] = b"mouse-keyboard/input/1";
pub(crate) const INPUT_V2: &[u8] = b"mouse-keyboard/input/2";
pub(crate) const INPUT_V3: &[u8] = b"mouse-keyboard/input/3";
const CONTROL_MARKER: u8 = 0x49;
type PendingStreams = tokio::task::JoinSet<Option<(SendStream, RecvStream)>>;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);
const WRITE_TIMEOUT: Duration = Duration::from_millis(250);
const FRAME_LIMIT: usize = 1024;
const BUFFER_LIMIT: u32 = 16 * 1024;

pub(crate) struct Channel {
    pub send: SendStream,
    pub recv: RecvStream,
    pub(crate) connection: Connection,
    pub(crate) v2: bool,
    pub(crate) v3: bool,
    _unclassified: Option<PendingStreams>,
    _endpoint: Endpoint,
}

pub(crate) fn listen(
    identity: &Identity,
    addr: SocketAddrV4,
    controller_pin: [u8; 32],
) -> Result<Endpoint> {
    listen_with_protocols(identity, addr, controller_pin, &[INPUT_V1])
}

pub(crate) fn listen_with_protocols(
    identity: &Identity,
    addr: SocketAddrV4,
    controller_pin: [u8; 32],
    protocols: &[&[u8]],
) -> Result<Endpoint> {
    let provider = Arc::new(default_provider());
    let verifier = PinnedPeer {
        fingerprint: controller_pin,
        signatures: provider.signature_verification_algorithms,
    };
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(Arc::new(verifier))
        .with_single_cert(vec![identity.cert()], identity.key())?;
    tls.alpn_protocols = protocols.iter().map(|protocol| protocol.to_vec()).collect();
    tls.send_tls13_tickets = 0;
    tls.session_storage = Arc::new(NoServerSessionStorage {});

    let mut config = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
    config.transport_config(
        if protocols.contains(&INPUT_V2) || protocols.contains(&INPUT_V3) {
            transport_multiplexed(protocols.contains(&INPUT_V3))
        } else {
            transport(1)
        },
    );
    config.migration(false);
    Ok(Endpoint::server(config, addr.into())?)
}

pub(crate) async fn accept(endpoint: &Endpoint) -> Result<Channel> {
    let incoming = endpoint.accept().await.ok_or("输入监听已关闭。")?;
    if !lan_address(incoming.remote_address()) {
        incoming.refuse();
        return Err("输入共享仅接受局域网 IPv4 地址。".into());
    }
    tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        let connection = incoming.await?;
        if !lan_address(connection.remote_address()) {
            return Err("输入共享仅接受局域网 IPv4 地址。".into());
        }
        let protocol = negotiated_protocol(&connection);
        let v3 = protocol.as_deref() == Some(INPUT_V3);
        let v2 = v3 || protocol.as_deref() == Some(INPUT_V2);
        let mut unclassified = v2.then(tokio::task::JoinSet::new);
        let (send, recv) = if let Some(streams) = &mut unclassified {
            accept_control(&connection, streams).await?
        } else {
            connection.accept_bi().await?
        };
        Ok(Channel {
            send,
            recv,
            connection,
            v2,
            v3,
            _unclassified: unclassified,
            _endpoint: endpoint.clone(),
        })
    })
    .await
    .map_err(|_| "等待输入连接超时。")?
}

pub(crate) async fn dial(
    identity: &Identity,
    bind: SocketAddrV4,
    address: SocketAddrV4,
    receiver_pin: [u8; 32],
) -> Result<Channel> {
    dial_with_protocols(identity, bind, address, receiver_pin, &[INPUT_V1]).await
}

pub(crate) async fn dial_with_protocols(
    identity: &Identity,
    bind: SocketAddrV4,
    address: SocketAddrV4,
    receiver_pin: [u8; 32],
    protocols: &[&[u8]],
) -> Result<Channel> {
    if !local_ip(*address.ip()) {
        return Err("输入共享仅允许连接局域网 IPv4 地址。".into());
    }
    let provider = Arc::new(default_provider());
    let verifier = PinnedPeer {
        fingerprint: receiver_pin,
        signatures: provider.signature_verification_algorithms,
    };
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_client_auth_cert(vec![identity.cert()], identity.key())?;
    tls.alpn_protocols = protocols.iter().map(|protocol| protocol.to_vec()).collect();
    tls.resumption = rustls::client::Resumption::disabled();

    let mut config = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
    config.transport_config(
        if protocols.contains(&INPUT_V2) || protocols.contains(&INPUT_V3) {
            transport_multiplexed(protocols.contains(&INPUT_V3))
        } else {
            transport(0)
        },
    );
    let endpoint = Endpoint::client(bind.into())?;
    tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        let connection = endpoint
            .connect_with(config, address.into(), SERVER_NAME)?
            .await?;
        let protocol = negotiated_protocol(&connection);
        let v3 = protocol.as_deref() == Some(INPUT_V3);
        let v2 = v3 || protocol.as_deref() == Some(INPUT_V2);
        let (mut send, recv) = connection.open_bi().await?;
        if v2 {
            send.set_priority(8)?;
            send.write_all(&[CONTROL_MARKER]).await?;
        }
        Ok(Channel {
            send,
            recv,
            connection,
            v2,
            v3,
            _unclassified: None,
            _endpoint: endpoint,
        })
    })
    .await
    .map_err(|_| "建立输入连接超时。")?
}

fn negotiated_protocol(connection: &Connection) -> Option<Vec<u8>> {
    connection
        .handshake_data()?
        .downcast::<quinn::crypto::rustls::HandshakeData>()
        .ok()?
        .protocol
}

#[cfg(test)]
impl Channel {
    pub(crate) fn negotiated_protocol(&self) -> Option<Vec<u8>> {
        negotiated_protocol(&self.connection)
    }
}

async fn accept_control(
    connection: &Connection,
    streams: &mut PendingStreams,
) -> Result<(SendStream, RecvStream)> {
    // A Swift QUIC group can reserve a lower stream ID without writing to it.
    loop {
        tokio::select! {
            stream = connection.accept_bi(), if streams.len() < 4 => {
                let (send, mut recv) = stream?;
                streams.spawn(async move {
                    let mut marker = [0];
                    recv.read_exact(&mut marker).await.ok()?;
                    (marker[0] == CONTROL_MARKER).then_some((send, recv))
                });
            }
            stream = streams.join_next(), if !streams.is_empty() => {
                if let Some((send, recv)) = stream.ok_or("输入控制流已结束。")?? {
                    send.set_priority(8)?;
                    return Ok((send, recv));
                }
            }
        }
    }
}

fn transport_multiplexed(files: bool) -> Arc<TransportConfig> {
    const MIB: u32 = 1024 * 1024;
    let (stream, connection, send) = if files {
        (2 * MIB, 8 * MIB, 8 * MIB)
    } else {
        (256 * 1024, 2 * MIB, 2 * MIB)
    };
    let mut config = TransportConfig::default();
    config
        .max_concurrent_bidi_streams(4_u8.into())
        .max_concurrent_uni_streams(4_u8.into())
        .datagram_receive_buffer_size(None)
        .max_idle_timeout(Some(VarInt::from_u32(5000).into()))
        .stream_receive_window(stream.into())
        .receive_window(connection.into())
        .send_window(send.into());
    Arc::new(config)
}

fn lan_address(addr: SocketAddr) -> bool {
    matches!(addr, SocketAddr::V4(addr) if local_ip(*addr.ip()))
}

fn transport(peer_bidi_streams: u8) -> Arc<TransportConfig> {
    let mut config = TransportConfig::default();
    config
        .max_concurrent_bidi_streams(peer_bidi_streams.into())
        .max_concurrent_uni_streams(0_u8.into())
        .datagram_receive_buffer_size(None)
        .max_idle_timeout(Some(VarInt::from_u32(5000).into()))
        .stream_receive_window(BUFFER_LIMIT.into())
        .receive_window(BUFFER_LIMIT.into())
        .send_window(BUFFER_LIMIT.into());
    Arc::new(config)
}

#[derive(Debug)]
struct PinnedPeer {
    fingerprint: [u8; 32],
    signatures: WebPkiSupportedAlgorithms,
}

impl PinnedPeer {
    fn verify(
        &self,
        cert: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
    ) -> std::result::Result<(), TlsError> {
        if cert.is_empty() || cert.len() > 4096 || !chain.is_empty() {
            return Err(CertificateError::BadEncoding.into());
        }
        if fingerprint(cert.as_ref()) != self.fingerprint {
            return Err(CertificateError::ApplicationVerificationFailure.into());
        }
        Ok(())
    }
}

// Preserve rustls handshake signature checks from the pairing transport so
// presenting a pinned certificate still requires proof of private-key possession.
macro_rules! verify_signatures {
    () => {
        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            signature: &DigitallySignedStruct,
        ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
            verify_tls12_signature(message, cert, signature, &self.signatures)
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            signature: &DigitallySignedStruct,
        ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
            verify_tls13_signature(message, cert, signature, &self.signatures)
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.signatures.supported_schemes()
        }
    };
}

impl ServerCertVerifier for PinnedPeer {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, TlsError> {
        self.verify(cert, chain)?;
        Ok(ServerCertVerified::assertion())
    }

    verify_signatures!();
}

impl ClientCertVerifier for PinnedPeer {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        cert: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> std::result::Result<ClientCertVerified, TlsError> {
        self.verify(cert, chain)?;
        Ok(ClientCertVerified::assertion())
    }

    verify_signatures!();
}

pub(crate) async fn write<T: Serialize>(send: &mut SendStream, value: &T) -> Result<()> {
    let body = serde_json::to_vec(value)?;
    if body.len() > FRAME_LIMIT {
        return Err("输入消息超出长度限制。".into());
    }
    let mut frame = [0_u8; FRAME_LIMIT + 2];
    frame[..2].copy_from_slice(&(body.len() as u16).to_be_bytes());
    frame[2..2 + body.len()].copy_from_slice(&body);
    match tokio::time::timeout(WRITE_TIMEOUT, send.write_all(&frame[..2 + body.len()])).await {
        Ok(result) => Ok(result?),
        Err(_) => {
            let _ = send.reset(1_u8.into());
            Err("发送输入消息超时。".into())
        }
    }
}

// Dropping this future mid-frame may consume bytes from the stream. Keep the
// same future pending across unrelated events or discard the channel.
pub(crate) async fn read<T: DeserializeOwned>(recv: &mut RecvStream) -> Result<T> {
    let mut header = [0_u8; 2];
    recv.read_exact(&mut header).await?;
    let length = usize::from(u16::from_be_bytes(header));
    if !(1..=FRAME_LIMIT).contains(&length) {
        return Err("输入消息长度无效。".into());
    }
    let mut body = [0_u8; FRAME_LIMIT];
    recv.read_exact(&mut body[..length]).await?;
    serde_json::from_slice(&body[..length]).map_err(|_| "输入消息格式无效。".into())
}

#[cfg(test)]
mod tests {
    use std::{
        net::{Ipv4Addr, SocketAddrV4},
        time::Duration,
    };

    use crate::store::{fingerprint, Identity};

    use super::{accept, dial, listen, read, write};

    const LOCAL: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0);

    #[tokio::test]
    async fn paired_peers_exchange_input_frames_in_both_directions() {
        let receiver = Identity::generate().unwrap();
        let controller = Identity::generate().unwrap();
        let receiver_pin = fingerprint(receiver.cert().as_ref());
        let endpoint = listen(&receiver, LOCAL, fingerprint(controller.cert().as_ref())).unwrap();
        let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, endpoint.local_addr().unwrap().port());
        let _channels = tokio::join!(
            async {
                let mut client = dial(&controller, LOCAL, address, receiver_pin)
                    .await
                    .unwrap();
                assert_eq!(
                    client.negotiated_protocol().as_deref(),
                    Some(super::INPUT_V1)
                );
                let full_frame = "x".repeat(1022);
                assert!(write(&mut client.send, &"x".repeat(1023)).await.is_err());
                write(&mut client.send, &full_frame).await.unwrap();
                assert_eq!(read::<u32>(&mut client.recv).await.unwrap(), 42);
                client
            },
            async {
                let mut server = accept(&endpoint).await.unwrap();
                assert_eq!(
                    read::<String>(&mut server.recv).await.unwrap(),
                    "x".repeat(1022)
                );
                write(&mut server.send, &42_u32).await.unwrap();
                server
            }
        );
    }

    #[tokio::test]
    async fn peers_reject_wrong_certificate_pins() {
        let receiver = Identity::generate().unwrap();
        let controller = Identity::generate().unwrap();
        let receiver_pin = fingerprint(receiver.cert().as_ref());
        let controller_pin = fingerprint(controller.cert().as_ref());

        let endpoint = listen(&receiver, LOCAL, controller_pin).unwrap();
        let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, endpoint.local_addr().unwrap().port());
        let (client, _) = tokio::join!(
            dial(&controller, LOCAL, address, controller_pin),
            accept(&endpoint)
        );
        assert!(client.is_err());

        let endpoint = listen(&receiver, LOCAL, receiver_pin).unwrap();
        let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, endpoint.local_addr().unwrap().port());
        let (_, server) = tokio::join!(
            async {
                if let Ok(mut client) = dial(&controller, LOCAL, address, receiver_pin).await {
                    let _ = write(&mut client.send, &42_u32).await;
                    let _ = read::<u32>(&mut client.recv).await;
                }
            },
            accept(&endpoint)
        );
        assert!(server.is_err());
    }

    #[tokio::test]
    async fn a_peer_cannot_send_an_oversized_frame() {
        let receiver = Identity::generate().unwrap();
        let controller = Identity::generate().unwrap();
        let receiver_pin = fingerprint(receiver.cert().as_ref());
        let endpoint = listen(&receiver, LOCAL, fingerprint(controller.cert().as_ref())).unwrap();
        let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, endpoint.local_addr().unwrap().port());
        let _channels = tokio::join!(
            async {
                let mut client = dial(&controller, LOCAL, address, receiver_pin)
                    .await
                    .unwrap();
                client
                    .send
                    .write_all(&1025_u16.to_be_bytes())
                    .await
                    .unwrap();
                client
            },
            async {
                let mut server = accept(&endpoint).await.unwrap();
                assert!(tokio::time::timeout(
                    Duration::from_secs(1),
                    read::<String>(&mut server.recv)
                )
                .await
                .expect("reject the advertised length before waiting for the body")
                .is_err());
                server
            }
        );
    }
}

#[cfg(test)]
#[path = "../../../../protocol/multistream.rs"]
mod multistream;
