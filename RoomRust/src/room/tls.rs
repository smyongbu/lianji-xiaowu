//! An ephemeral certificate is authenticated by comparing the six digit room
//! code. Direct transfers instead pin the digest introduced via the room link.
use anyhow::{ensure, Context, Result};
use rand::{rngs::OsRng, RngCore};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use tokio_rustls::{
    rustls::{
        self,
        client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        crypto::{verify_tls12_signature, verify_tls13_signature, WebPkiSupportedAlgorithms},
        pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
        DigitallySignedStruct, SignatureScheme,
    },
    TlsAcceptor, TlsConnector, TlsStream,
};

pub(super) const LEGACY_PROTOCOL: &[u8] = b"bridge-room/l2-2";
const LARGE_ROOM_PROTOCOL: &[u8] = b"bridge-room/l2-3";
const ROOM_PROTOCOLS: &[&[u8]] = &[LARGE_ROOM_PROTOCOL, LEGACY_PROTOCOL];

#[derive(Debug)]
struct PeerCertificate {
    pin: Option<[u8; 32]>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PeerCertificate {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let digest: [u8; 32] = Sha256::digest(cert.as_ref()).into();
        if self.pin.is_some_and(|pinned| pinned != digest) {
            return Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(msg, cert, signature, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(msg, cert, signature, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

// This build selects ring explicitly for the existing TLS 1.2/1.3 endpoints.
// It has no post-quantum key exchange. If a future protocol requires hybrid
// groups, migrate both room and direct-file endpoints to a capable provider.
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    #[expect(
        deprecated,
        reason = "rustls 0.23.49 ring provider lacks post-quantum groups"
    )]
    let selected = rustls::crypto::ring::default_provider();
    Arc::new(selected)
}

pub fn connector(alpn: &[u8], certificate_sha256: Option<[u8; 32]>) -> TlsConnector {
    connector_with_protocols(&[alpn], certificate_sha256)
}

fn connector_with_protocols(protocols: &[&[u8]], certificate_sha256: Option<[u8; 32]>) -> TlsConnector {
    let builder = rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .expect("ring provides TLS 1.2/1.3 cipher suites");
    let verifier = PeerCertificate {
        pin: certificate_sha256,
        algorithms: builder.crypto_provider().signature_verification_algorithms,
    };
    let mut config = builder
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    config.alpn_protocols = protocols.iter().map(|protocol| protocol.to_vec()).collect();
    Arc::new(config).into()
}

pub fn acceptor(alpn: &[u8]) -> Result<(TlsAcceptor, Vec<u8>)> {
    acceptor_with_protocols(&[alpn])
}

fn acceptor_with_protocols(protocols: &[&[u8]]) -> Result<(TlsAcceptor, Vec<u8>)> {
    let identity = rcgen::generate_simple_self_signed(vec!["BridgeRoom".into()])?;
    let key = PrivatePkcs8KeyDer::from(identity.key_pair.serialize_der());
    let cert = identity.cert.der();
    let mut config = rustls::ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], key.into())?;
    config.alpn_protocols = protocols.iter().map(|protocol| protocol.to_vec()).collect();
    Ok((TlsAcceptor::from(Arc::new(config)), cert.to_vec()))
}

fn check_code(cert: &[u8], host: &[u8; 32], guest: &[u8; 32]) -> String {
    let hash = Sha256::new()
        .chain_update(cert)
        .chain_update(host)
        .chain_update(guest)
        .finalize();
    let number = u32::from_be_bytes(hash[..4].try_into().unwrap()) % 1_000_000;
    format!("{number:06}")
}

pub(super) fn host_config() -> Result<(TlsAcceptor, Vec<u8>)> {
    acceptor_with_protocols(ROOM_PROTOCOLS)
}

pub(super) async fn accept(
    config: TlsAcceptor,
    cert: &[u8],
    socket: TcpStream,
) -> Result<(TlsStream<TcpStream>, String)> {
    let mut link = config.accept(socket).await?;
    ensure!(
        link.get_ref().1.alpn_protocol().is_some_and(|p| ROOM_PROTOCOLS.contains(&p)),
        "请双方使用相同的联机版本。"
    );
    let mut host = [0; 32];
    let mut guest = [0; 32];
    OsRng.fill_bytes(&mut host);
    link.write_all(&Sha256::digest(host)).await?;
    link.flush().await?;
    link.read_exact(&mut guest).await?;
    link.write_all(&host).await?;
    link.flush().await?;
    Ok((link.into(), check_code(cert, &host, &guest)))
}

pub(super) fn supports_large_room(stream: &TlsStream<TcpStream>) -> bool {
    stream.get_ref().1.alpn_protocol() == Some(LARGE_ROOM_PROTOCOL)
}

pub(super) async fn connect(socket: TcpStream) -> Result<(TlsStream<TcpStream>, String)> {
    connect_with_protocols(socket, ROOM_PROTOCOLS).await
}

pub(super) async fn connect_with_protocols(
    socket: TcpStream,
    protocols: &[&[u8]],
) -> Result<(TlsStream<TcpStream>, String)> {
    let mut link = connector_with_protocols(protocols, None)
        .connect("bridgeroom".try_into()?, socket)
        .await?;
    ensure!(
        link.get_ref().1.alpn_protocol().is_some_and(|p| protocols.contains(&p)),
        "请双方使用相同的联机版本。"
    );
    let mut commitment = [0; 32];
    let mut guest = [0; 32];
    let mut host = [0; 32];
    link.read_exact(&mut commitment).await?;
    OsRng.fill_bytes(&mut guest);
    link.write_all(&guest).await?;
    link.flush().await?;
    link.read_exact(&mut host).await?;
    ensure!(
        commitment == <[u8; 32]>::from(Sha256::digest(host)),
        "核对码验证失败。"
    );
    let cert = link
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|chain| chain.first())
        .context("房主证书缺失。")?;
    let code = check_code(cert.as_ref(), &host, &guest);
    Ok((link.into(), code))
}
