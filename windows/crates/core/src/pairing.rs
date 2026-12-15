use std::{
    net::{SocketAddr, SocketAddrV4},
    sync::Arc,
    time::Duration,
};

use quinn::{
    crypto::rustls::{QuicClientConfig, QuicServerConfig},
    Connection, Endpoint, Incoming, RecvStream, SendStream, TransportConfig,
};
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{
        ring::default_provider, verify_tls12_signature, verify_tls13_signature,
        WebPkiSupportedAlgorithms,
    },
    pki_types::{CertificateDer, ServerName, UnixTime},
    server::danger::{ClientCertVerified, ClientCertVerifier},
    DigitallySignedStruct, DistinguishedName, SignatureScheme,
};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::{
    discovery::{local_ip, Device, LIMIT},
    store::{fingerprint, Identity},
    Peer, Result,
};

pub const SERVER_NAME: &str = "mouse-keyboard.local";
pub const PORT: u16 = 47834;
pub const TIMEOUT: Duration = Duration::from_secs(60);
const ALPN: &[u8] = b"mouse-keyboard/pair/1";

pub struct Invitation {
    pub generation: u64,
    pub peer: Peer,
    pub code: String,
    pub decision: oneshot::Sender<bool>,
}

pub fn endpoint(identity: &Identity, addr: SocketAddrV4) -> Result<Endpoint> {
    let provider = Arc::new(default_provider());
    let verifier = Arc::new(PairingVerifier(provider.signature_verification_algorithms));

    let mut server = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(verifier.clone())
        .with_single_cert(vec![identity.cert()], identity.key())?;
    server.alpn_protocols = vec![ALPN.to_vec()];
    server.send_tls13_tickets = 0;
    let mut server =
        quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(server)?));
    server.transport = transport();
    server.migration(false);

    let mut client = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![identity.cert()], identity.key())?;
    client.alpn_protocols = vec![ALPN.to_vec()];
    client.resumption = rustls::client::Resumption::disabled();
    let mut client = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(client)?));
    client.transport_config(transport());

    let mut endpoint = Endpoint::server(server, addr.into())?;
    endpoint.set_default_client_config(client);
    Ok(endpoint)
}

fn transport() -> Arc<TransportConfig> {
    let mut config = TransportConfig::default();
    config
        .max_concurrent_bidi_streams(1_u8.into())
        .max_concurrent_uni_streams(0_u8.into())
        .datagram_receive_buffer_size(None)
        .max_idle_timeout(quinn::IdleTimeout::try_from(TIMEOUT).ok());
    Arc::new(config)
}

#[derive(Debug)]
struct PairingVerifier(WebPkiSupportedAlgorithms);

impl PairingVerifier {
    fn cert_shape(
        cert: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
    ) -> std::result::Result<(), rustls::Error> {
        if cert.is_empty() || cert.len() > 4096 || !chain.is_empty() {
            return Err(rustls::Error::General("invalid pairing certificate".into()));
        }
        Ok(())
    }
}

// Signature verification follows MyKVM quic_transport.rs (20e00a8), MIT.
// These verifiers are only used for enrollment. A valid handshake proves key
// possession, while the human comparison authenticates the specific session.
macro_rules! verify_signatures {
    () => {
        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            sig: &DigitallySignedStruct,
        ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
            verify_tls12_signature(message, cert, sig, &self.0)
        }
        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            sig: &DigitallySignedStruct,
        ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
            verify_tls13_signature(message, cert, sig, &self.0)
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.0.supported_schemes()
        }
    };
}

impl ServerCertVerifier for PairingVerifier {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _time: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        Self::cert_shape(cert, chain)?;
        Ok(ServerCertVerified::assertion())
    }
    verify_signatures!();
}

impl ClientCertVerifier for PairingVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        cert: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _time: UnixTime,
    ) -> std::result::Result<ClientCertVerified, rustls::Error> {
        Self::cert_shape(cert, chain)?;
        Ok(ClientCertVerified::assertion())
    }
    verify_signatures!();
}

pub enum Target {
    Outbound(Endpoint, SocketAddrV4, Option<Uuid>),
    Inbound(Box<Incoming>),
}

pub async fn pair(
    target: Target,
    local: Device,
    events: mpsc::Sender<Invitation>,
    generation: u64,
) -> Result<Peer> {
    tokio::time::timeout(TIMEOUT, async {
        let (connection, initiator, expected) = match target {
            Target::Outbound(endpoint, addr, id) => {
                // An unarmed peer has no listener. Keep the approval window separate.
                let connect = endpoint.connect(addr.into(), SERVER_NAME)?;
                let connection = tokio::time::timeout(Duration::from_secs(3),connect).await
                    .map_err(|_| "连接超时，请确认对方已允许配对 / Connection timed out. Check Allow pairing.")??;
                (connection,true,id)
            }
            Target::Inbound(incoming) => ((*incoming).await?, false, None),
        };
        let peer = exchange(&connection, initiator, expected, local, events, generation).await?;
        // Let the transport acknowledge the peer's final frame before releasing
        // the last handle. A disconnect can still leave one side saved.
        tokio::spawn(async move {
            let _ = tokio::time::timeout(Duration::from_secs(5), connection.closed()).await;
        });
        Ok(peer)
    })
    .await
    .map_err(|_| "配对已超时，请在两台设备上重新发起。")?
}

async fn exchange(
    connection: &Connection,
    initiator: bool,
    expected: Option<Uuid>,
    local: Device,
    events: mpsc::Sender<Invitation>,
    generation: u64,
) -> Result<Peer> {
    if !matches!(connection.remote_address(), SocketAddr::V4(addr) if local_ip(*addr.ip())) {
        return Err("配对仅接受本地 IPv4 地址。".into());
    }
    let cert = connection
        .peer_identity()
        .and_then(|identity| identity.downcast::<Vec<CertificateDer<'static>>>().ok())
        .and_then(|certs| certs.into_iter().next())
        .ok_or("对端未提供证书。")?;
    let mut key = [0_u8; 8];
    connection
        .export_keying_material(&mut key, b"EXPORTER-mouse-keyboard-pair-v1", b"")
        .map_err(|_| "无法生成配对校验码。")?;
    let code = key
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[left, right]| format!("{left:02X}{right:02X}"))
        .collect::<Vec<_>>()
        .join(" ");

    let (mut send, mut recv) = if initiator {
        connection.open_bi().await?
    } else {
        connection.accept_bi().await?
    };
    send_hello(&mut send, &local).await?;
    let remote = read_hello(&mut recv).await?;
    let digest = fingerprint(cert.as_ref());
    if !remote.valid() || remote.id == local.id || expected.is_some_and(|id| id != remote.id) {
        return Err("对端身份与所选设备不一致。".into());
    }
    let peer = Peer {
        id: remote.id,
        name: remote.name,
        role: remote.role,
        fingerprint: digest,
    };
    let (tx, rx) = oneshot::channel();
    events
        .send(Invitation {
            generation,
            peer: peer.clone(),
            code,
            decision: tx,
        })
        .await?;
    // Read approval while the local user compares, so a refusal or disconnect
    // is visible without waiting for the local decision.
    tokio::try_join!(
        async {
            let approved = rx.await.unwrap_or(false);
            send.write_all(&[u8::from(approved)]).await?;
            if !approved {
                let _ = send.finish();
                return Err("配对已取消。".into());
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        },
        expect_byte(&mut recv, 1, "对方取消了配对。")
    )?;

    // The initiator confirms it saw the peer's approval. The receiver replies
    // only after seeing that confirmation.
    if initiator {
        send.write_all(&[2]).await?;
        expect_byte(&mut recv, 3, "对方未完成配对。").await?;
    } else {
        expect_byte(&mut recv, 2, "对方未完成配对。").await?;
        send.write_all(&[3]).await?;
    }
    send.finish()?;
    recv.read_to_end(0).await?;
    if send.stopped().await?.is_some() {
        return Err("对方中止了配对。".into());
    }
    Ok(peer)
}

async fn expect_byte(stream: &mut RecvStream, value: u8, error: &'static str) -> Result<()> {
    let mut byte = [0];
    stream.read_exact(&mut byte).await?;
    if byte != [value] {
        return Err(error.into());
    }
    Ok(())
}

async fn send_hello(stream: &mut SendStream, device: &Device) -> Result<()> {
    let bytes = serde_json::to_vec(device)?;
    stream
        .write_all(&(bytes.len() as u16).to_be_bytes())
        .await?;
    stream.write_all(&bytes).await?;
    Ok(())
}

async fn read_hello(stream: &mut RecvStream) -> Result<Device> {
    let mut length = [0; 2];
    stream.read_exact(&mut length).await?;
    let length = usize::from(u16::from_be_bytes(length));
    if length > LIMIT {
        return Err("配对消息超出长度限制。".into());
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await?;
    Ok(serde_json::from_slice(&body)?)
}
