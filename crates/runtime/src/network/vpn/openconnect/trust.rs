//! Whether the system trusts a server that OpenConnect asked about, over a TLS connection
//! of our own.
use base64::{Engine, engine::general_purpose::STANDARD};
// scaffold: for `system_trusts`.
use rustls::{pki_types::CertificateDer, server::ParsedCertificate};
use rustls_native_certs as _;
use sha2::{Digest, Sha256};
use std::net::SocketAddr;
use tokio_rustls as _;

/// True only if the certificate at `address` is valid for `name` in the system's store and
/// has the key of `fingerprint`. Any error is false: then the user decides.
// scaffold: body by vpn-openconnect
pub(super) async fn system_trusts(_address: SocketAddr, _name: &str, _fingerprint: &str) -> bool {
    false
}

/// The public key as OpenConnect prints it: `pin-sha256:` and the hash of the
/// `SubjectPublicKeyInfo`.
pub(super) fn pin(certificate: &CertificateDer<'_>) -> Result<String, rustls::Error> {
    let key = ParsedCertificate::try_from(certificate)?.subject_public_key_info();
    Ok(format!(
        "pin-sha256:{}",
        STANDARD.encode(Sha256::digest(&key))
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Self-signed for vpn.example.test. Its private key was thrown away.
    const CERTIFICATE: &str = "
        MIIBiTCCAS+gAwIBAgIUclOS0JWGrID3iH3WnoKUxwSPZugwCgYIKoZIzj0EAwIw
        GzEZMBcGA1UEAwwQdnBuLmV4YW1wbGUudGVzdDAgFw0yNjEyMjUwNjIyMzNaGA8y
        MTI2MTIwMTA2MjIzM1owGzEZMBcGA1UEAwwQdnBuLmV4YW1wbGUudGVzdDBZMBMG
        ByqGSM49AgEGCCqGSM49AwEHA0IABDtCNETNAV/aAzh/iq0H2w+b9/s5MlY3Lyde
        UXs1xW1in+z1ymeCWmgzScL5qf6i7JqOFx4Gos+gEBqrAqCLlNijTzBNMB0GA1Ud
        DgQWBBSl4I4HEm8eENXhxo64KTThDmG0ljAPBgNVHRMBAf8EBTADAQH/MBsGA1Ud
        EQQUMBKCEHZwbi5leGFtcGxlLnRlc3QwCgYIKoZIzj0EAwIDSAAwRQIhAJLVans7
        c+jUBtxWD7JFqDHbqeE/03JgU2IOuU7gIU32AiB19xwdP+VNdX/jrrw20QVUv3dO
        BsxgZj+6YvpyGV2Jbg==
    ";
    /// Of the same certificate, computed with the openssl tool.
    const PIN: &str = "pin-sha256:mBbQoiW7P1eNDGNuyGvuJsxtCPfSbEJv+zro2RssJeY=";

    #[test]
    fn the_pin_is_the_hash_of_the_public_key() {
        let text: String = CERTIFICATE.split_whitespace().collect();
        let mut der = STANDARD.decode(text).unwrap();
        assert_eq!(pin(&der.clone().into()).unwrap(), PIN);
        assert!(super::super::login::valid_pin(PIN));
        der.truncate(100);
        assert!(pin(&der.into()).is_err());
    }
}
