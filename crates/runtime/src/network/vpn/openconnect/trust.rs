//! Whether the system trusts a server that OpenConnect asked about, over a TLS connection
//! of our own.
use base64::{Engine, engine::general_purpose::STANDARD};
use rustls::{
    CertificateError, ClientConfig, RootCertStore,
    pki_types::{CertificateDer, ServerName},
    server::ParsedCertificate,
};
use sha2::{Digest, Sha256};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::{net::TcpStream, time::timeout};
use tokio_rustls::TlsConnector;

pub(super) const UNVERIFIED: &str = "OpenConnect could not verify this certificate.";

/// Which authorities count.
#[derive(Clone)]
pub(super) enum Roots {
    System,
    #[cfg(test)]
    Only(RootCertStore),
}
impl Roots {
    async fn load(&self) -> Option<RootCertStore> {
        match self {
            Self::System => tokio::task::spawn_blocking(|| {
                let mut roots = RootCertStore::empty();
                roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
                roots
            })
            .await
            .ok(),
            #[cfg(test)]
            Self::Only(roots) => Some(roots.clone()),
        }
    }
}

/// The only one that this program contains.
#[allow(deprecated)] // For its lack of post-quantum algorithms. No secret is sent here.
fn ring() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Ok only if the certificate at `address` is valid for `name` in the system's store and has
/// the key of `fingerprint`. Otherwise the reason, and the user decides.
pub(super) async fn check(
    address: SocketAddr,
    name: &str,
    fingerprint: &str,
    roots: &Roots,
    limit: Duration,
) -> Result<(), &'static str> {
    timeout(limit, connect(address, name, fingerprint, roots))
        .await
        .unwrap_or(Err(UNVERIFIED))
}

async fn connect(
    address: SocketAddr,
    name: &str,
    fingerprint: &str,
    roots: &Roots,
) -> Result<(), &'static str> {
    let roots = roots.load().await.ok_or(UNVERIFIED)?;
    let config = ClientConfig::builder_with_provider(ring())
        .with_safe_default_protocol_versions()
        .map_err(|_| UNVERIFIED)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = ServerName::try_from(name.to_owned()).map_err(|_| UNVERIFIED)?;
    let stream = TcpStream::connect(address).await.map_err(|_| UNVERIFIED)?;
    let connected = TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await
        .map_err(|e| reason(&e))?;
    // The handshake has checked chain, name and time. Another server may have answered it.
    let certificate = connected.get_ref().1.peer_certificates();
    let certificate = certificate.and_then(|all| all.first()).ok_or(UNVERIFIED)?;
    match pin(certificate) {
        Ok(found) if found == fingerprint => Ok(()),
        _ => Err(UNVERIFIED),
    }
}

/// The client itself only says that it was told not to trust the system.
fn reason(error: &std::io::Error) -> &'static str {
    let error = error.get_ref().and_then(|e| e.downcast_ref());
    let Some(rustls::Error::InvalidCertificate(error)) = error else {
        return UNVERIFIED;
    };
    match error {
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
            "The certificate does not match the server name."
        }
        CertificateError::Expired | CertificateError::ExpiredContext { .. } => {
            "The certificate has expired."
        }
        CertificateError::UnknownIssuer => "The certificate issuer is unknown.",
        _ => UNVERIFIED,
    }
}

/// The public key as OpenConnect prints it: `pin-sha256:` and the hash of the
/// `SubjectPublicKeyInfo`.
fn pin(certificate: &CertificateDer<'_>) -> Result<String, rustls::Error> {
    let key = ParsedCertificate::try_from(certificate)?.subject_public_key_info();
    Ok(format!(
        "pin-sha256:{}",
        STANDARD.encode(Sha256::digest(&key))
    ))
}

/// A TLS server with synthetic certificates. The key of their authority was thrown away.
#[cfg(test)]
pub(super) mod server {
    use super::*;
    use rustls::{ServerConfig, pki_types::PrivateKeyDer, pki_types::pem::PemObject};
    use tokio::net::TcpListener;

    pub(in super::super) const NAME: &str = "vpn.example.test";
    /// Computed with the openssl tool.
    pub(in super::super) const PIN: &str =
        "pin-sha256:yqBrx6FahqBx4MCtM7LlcTaOlQnkxr/JL0ehaeJM9+4=";
    pub(in super::super) const VALID: &[u8] = include_bytes!("testdata/server");
    pub(in super::super) const EXPIRED: &[u8] = include_bytes!("testdata/expired");

    pub(in super::super) fn roots() -> Roots {
        let mut roots = RootCertStore::empty();
        let ca = CertificateDer::from_pem_slice(include_bytes!("testdata/ca")).unwrap();
        roots.add(ca).unwrap();
        Roots::Only(roots)
    }

    pub(in super::super) async fn start(certificate: &[u8]) -> SocketAddr {
        let chain = vec![CertificateDer::from_pem_slice(certificate).unwrap()];
        let key = PrivateKeyDer::from_pem_slice(include_bytes!("testdata/server-key")).unwrap();
        let config = ServerConfig::builder_with_provider(ring())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let _ = acceptor.accept(stream).await;
            }
        });
        address
    }
}

#[cfg(test)]
mod tests {
    use super::{super::helper::valid_pin, server::*, *};

    const LIMIT: Duration = Duration::from_secs(10);

    #[tokio::test]
    async fn only_a_valid_chain_name_date_and_the_same_key_count() {
        let (address, roots) = (start(VALID).await, roots());
        assert!(valid_pin(PIN));
        assert_eq!(check(address, NAME, PIN, &roots, LIMIT).await, Ok(()));
        let other = format!("pin-sha256:{}=", "A".repeat(43));
        for (address, name, pin, roots, expected) in [
            (address, NAME, &*other, &roots, UNVERIFIED),
            (address, "not a name", PIN, &roots, UNVERIFIED),
            (
                address,
                "other.example.test",
                PIN,
                &roots,
                "The certificate does not match the server name.",
            ),
            (
                address,
                "127.0.0.1",
                PIN,
                &roots,
                "The certificate does not match the server name.",
            ),
            (
                start(EXPIRED).await,
                NAME,
                PIN,
                &roots,
                "The certificate has expired.",
            ),
            (
                address,
                NAME,
                PIN,
                &Roots::Only(RootCertStore::empty()),
                "The certificate issuer is unknown.",
            ),
        ] {
            let found = check(address, name, pin, roots, LIMIT).await;
            assert_eq!(found, Err(expected), "{name}");
        }
        // The store of this computer does not know the synthetic authority.
        assert!(
            check(address, NAME, PIN, &Roots::System, LIMIT)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_server_without_an_answer_is_not_trusted() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let short = Duration::from_millis(100);
        assert!(check(address, NAME, PIN, &roots(), short).await.is_err());
        drop(listener);
        assert!(check(address, NAME, PIN, &roots(), LIMIT).await.is_err());
    }

    #[test]
    fn a_broken_certificate_has_no_pin() {
        assert!(pin(&vec![0x30, 0x82, 0, 1].into()).is_err());
    }
}
