//! Certificate checks for FTPS: the bundled Mozilla roots, then a pin that the
//! user has accepted for this address and port.

use super::*;
use sha2::{Digest, Sha256};
use std::{
    io::ErrorKind,
    net::IpAddr,
    sync::{Arc, OnceLock},
};
use tokio::net::TcpStream;
use tokio_rustls::{
    TlsConnector,
    client::TlsStream,
    rustls::{
        CertificateError, ClientConfig, DigitallySignedStruct, Error, OtherError, RootCertStore,
        SignatureScheme,
        client::{
            WebPkiServerVerifier,
            danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        },
        crypto::{CryptoProvider, ring},
        pki_types::{CertificateDer, ServerName, UnixTime},
        server::ParsedCertificate,
    },
};

/// Certificates that the user has trusted on this device.
pub(crate) trait Pins: Sync {
    /// The accepted SHA-256 for this address and port, in hexadecimal.
    fn pin(&self, address: &str, port: u16) -> impl Future<Output = Result<Option<String>>> + Send;
}

impl Pins for rs_termix_core::Store {
    async fn pin(&self, address: &str, port: u16) -> Result<Option<String>> {
        self.tls_pin(address, port)
            .await
            .map_err(|_| FileFailure::other("The trusted certificates could not be read."))
    }
}

/// The contract asks for ring, which the runtime uses for SSH and HTTPS too. rustls
/// marks its provider as deprecated only because it lacks post-quantum key exchange.
#[allow(deprecated)]
pub(super) fn provider() -> CryptoProvider {
    ring::default_provider()
}

fn fingerprint(certificate: &CertificateDer<'_>) -> String {
    Sha256::digest(certificate)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Why a certificate was refused, on its way through rustls and tokio.
#[derive(Debug)]
enum Refusal {
    Untrusted(Certificate),
    Changed { offered: String, stored: String },
}
impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The certificate is not accepted")
    }
}
impl std::error::Error for Refusal {}
impl From<Refusal> for Error {
    fn from(refusal: Refusal) -> Self {
        CertificateError::Other(OtherError(Arc::new(refusal))).into()
    }
}

fn reason(error: &Error) -> Reason {
    let Error::InvalidCertificate(error) = error else {
        return Reason::Other;
    };
    match error {
        // The second one: the issuer only has the name of a known authority.
        CertificateError::UnknownIssuer | CertificateError::BadSignature => Reason::UnknownIssuer,
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
            Reason::WrongName
        }
        CertificateError::Expired | CertificateError::ExpiredContext { .. } => Reason::Expired,
        // `openssl req -x509` marks its self-signed certificates as authorities.
        // rustls has no name for this webpki error.
        CertificateError::Other(other) if other.0.to_string() == "CaUsedAsEndEntity" => {
            Reason::UnknownIssuer
        }
        _ => Reason::Other,
    }
}

#[derive(Debug)]
struct Verifier {
    inner: Arc<WebPkiServerVerifier>,
    pin: Option<String>,
    accepted: Arc<OnceLock<String>>,
}
impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, Error> {
        let offered = fingerprint(leaf);
        // A data connection must present what the control connection did.
        if let Some(stored) = self.accepted.get() {
            return if *stored == offered {
                Ok(ServerCertVerified::assertion())
            } else {
                Err(Refusal::Changed {
                    offered,
                    stored: stored.clone(),
                }
                .into())
            };
        }
        // Trusting a certificate that cannot be read would not help.
        ParsedCertificate::try_from(leaf)?;
        let Err(error) = self
            .inner
            .verify_server_cert(leaf, intermediates, name, ocsp, now)
        else {
            return Ok(ServerCertVerified::assertion());
        };
        match &self.pin {
            None => Err(Refusal::Untrusted(Certificate {
                sha256: offered,
                reason: reason(&error),
            })
            .into()),
            Some(pin) if pin.eq_ignore_ascii_case(&offered) => Ok(ServerCertVerified::assertion()),
            Some(pin) => Err(Refusal::Changed {
                offered,
                stored: pin.clone(),
            }
            .into()),
        }
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        leaf: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, Error> {
        self.inner.verify_tls12_signature(message, leaf, signature)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        leaf: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, Error> {
        self.inner.verify_tls13_signature(message, leaf, signature)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

/// TLS for one control connection and the data connections that belong to it.
/// Never share it wider: a resumed handshake does not ask the verifier, so it
/// would miss a pin that was changed or removed.
pub(super) struct Session {
    connector: TlsConnector,
    name: ServerName<'static>,
    accepted: Arc<OnceLock<String>>,
}
impl Session {
    pub(super) fn new(address: &str, pin: Option<String>) -> Result<Self> {
        let roots = RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        Self::with_roots(address, pin, roots)
    }

    pub(super) fn with_roots(
        address: &str,
        pin: Option<String>,
        roots: RootCertStore,
    ) -> Result<Self> {
        let setup = |_| FileFailure::other("TLS could not be set up.");
        let provider = Arc::new(provider());
        let accepted = Arc::new(OnceLock::new());
        let verifier = Verifier {
            inner: WebPkiServerVerifier::builder_with_provider(roots.into(), provider.clone())
                .build()
                .map_err(|_| FileFailure::other("TLS could not be set up."))?,
            pin,
            accepted: accepted.clone(),
        };
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(setup)?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth();
        // Certificates do not name the zone of a link-local address.
        let plain = address.split('%').next().unwrap_or_default();
        let name = match plain.parse::<IpAddr>() {
            Ok(ip) => ServerName::from(ip),
            Err(_) => ServerName::try_from(address.to_owned()).map_err(|_| FileFailure::Dns)?,
        };
        Ok(Self {
            connector: TlsConnector::from(Arc::new(config)),
            name,
            accepted,
        })
    }

    /// The first call decides on the certificate, every later one must see the same.
    pub(super) async fn handshake(&self, stream: TcpStream) -> Result<TlsStream<TcpStream>> {
        let stream = tokio::time::timeout(IDLE, self.connector.connect(self.name.clone(), stream))
            .await
            .map_err(|_| FileFailure::Timeout)?
            .map_err(|error| failure(&error))?;
        // Also after a resumed handshake, which has not asked the verifier.
        let offered = stream
            .get_ref()
            .1
            .peer_certificates()
            .and_then(|chain| chain.first())
            .map(fingerprint)
            .ok_or_else(|| FileFailure::other("The server presented no certificate."))?;
        let stored = self.accepted.get_or_init(|| offered.clone());
        if *stored != offered {
            return Err(FileFailure::CertificateChanged {
                offered,
                stored: stored.clone(),
            });
        }
        Ok(stream)
    }
}

fn failure(error: &std::io::Error) -> FileFailure {
    match error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<Error>())
    {
        Some(Error::InvalidCertificate(CertificateError::Other(OtherError(inner)))) => {
            match inner.downcast_ref::<Refusal>() {
                Some(Refusal::Untrusted(certificate)) => {
                    FileFailure::CertificateUntrusted(certificate.clone())
                }
                Some(Refusal::Changed { offered, stored }) => FileFailure::CertificateChanged {
                    offered: offered.clone(),
                    stored: stored.clone(),
                },
                None => unreadable(),
            }
        }
        Some(Error::InvalidCertificate(_)) => unreadable(),
        Some(_) => FileFailure::EncryptionUnavailable,
        // The server hung up instead of answering.
        None if matches!(
            error.kind(),
            ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::BrokenPipe
        ) =>
        {
            FileFailure::EncryptionUnavailable
        }
        None => FileFailure::other("The connection was closed during the TLS handshake."),
    }
}
fn unreadable() -> FileFailure {
    FileFailure::other("The server's certificate could not be read or does not match its key.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::{
        TlsAcceptor,
        rustls::{
            HandshakeKind, ServerConfig, SupportedProtocolVersion,
            pki_types::PrivatePkcs8KeyDer,
            sign::{CertifiedKey, SingleCertAndKey},
            version::{TLS12, TLS13},
        },
    };

    /// One full handshake, one resumed, one resumed with another accepted leaf.
    async fn resume(version: &'static SupportedProtocolVersion) {
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(vec!["localhost".into()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        let config = ServerConfig::builder_with_provider(Arc::new(provider()))
            .with_protocol_versions(&[version])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.der().clone()],
                PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
            )
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                if let Ok(mut stream) = acceptor.accept(stream).await {
                    let _ = stream.write_all(b"x").await;
                    let _ = stream.read(&mut [0]).await;
                }
            }
        });
        let pin = fingerprint(cert.der());
        let session = Session::new("localhost", Some(pin.clone())).unwrap();
        for expected in [HandshakeKind::Full, HandshakeKind::Resumed] {
            let stream = TcpStream::connect(address).await.unwrap();
            let mut stream = session.handshake(stream).await.unwrap();
            // Session tickets arrive with the first data.
            stream.read_exact(&mut [0]).await.unwrap();
            let state = stream.get_ref().1;
            assert_eq!(state.handshake_kind(), Some(expected), "{version:?}");
            assert_eq!(state.peer_certificates(), Some(&[cert.der().clone()][..]));
        }
        let other = Session {
            connector: session.connector.clone(),
            name: session.name.clone(),
            accepted: Arc::new(OnceLock::from("00".repeat(32))),
        };
        let stream = TcpStream::connect(address).await.unwrap();
        assert_eq!(
            other.handshake(stream).await.unwrap_err(),
            FileFailure::CertificateChanged {
                offered: pin,
                stored: "00".repeat(32)
            }
        );
    }
    #[tokio::test]
    async fn resumed_handshakes_keep_the_leaf_and_are_compared() {
        resume(&TLS13).await;
        resume(&TLS12).await;
    }
    /// The certificate is public: showing it must not be enough.
    #[tokio::test]
    async fn a_pinned_certificate_without_its_key_is_refused() {
        let [key, other] = [(); 2].map(|()| rcgen::KeyPair::generate().unwrap());
        let cert = rcgen::CertificateParams::new(vec!["localhost".into()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        for version in [&TLS12, &TLS13] {
            let other = PrivatePkcs8KeyDer::from(other.serialize_der()).into();
            let other = provider().key_provider.load_private_key(other).unwrap();
            let shown = CertifiedKey::new(vec![cert.der().clone()], other);
            let config = ServerConfig::builder_with_provider(Arc::new(provider()))
                .with_protocol_versions(&[version])
                .unwrap()
                .with_no_client_auth()
                .with_cert_resolver(Arc::new(SingleCertAndKey::from(shown)));
            let acceptor = TlsAcceptor::from(Arc::new(config));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let _ = acceptor.accept(stream).await;
            });
            let session = Session::new("localhost", Some(fingerprint(cert.der()))).unwrap();
            let stream = TcpStream::connect(address).await.unwrap();
            let error = session.handshake(stream).await.unwrap_err();
            assert_eq!(error, unreadable(), "{version:?}");
            assert!(session.accepted.get().is_none());
        }
    }
    #[test]
    fn names_and_addresses_are_accepted() {
        for address in [
            "ftp.example.test",
            "192.0.2.1",
            "2001:db8::1",
            "fe80::1%eth0",
        ] {
            assert!(Session::new(address, None).is_ok(), "{address}");
        }
        assert_eq!(
            Session::new("not a name", None).err(),
            Some(FileFailure::Dns)
        );
    }
}
