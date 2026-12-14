//! TLS for the HTTP listeners (rustls with the aws-lc-rs
//! provider; TLS 1.2 and 1.3 only).
//!
//! Certificates and keys are PEM files. The certificate file holds the
//! leaf certificate followed by any intermediates; the key file holds a
//! PKCS#8, PKCS#1 (RSA) or SEC1 (EC) private key.

pub mod self_signed;

pub use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use std::path::Path;
use std::sync::Arc;

/// The crypto provider used everywhere, so the choice never depends on
/// which rustls features other crates enable.
pub fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// Install [`provider`] as the process default (for libraries that build
/// their own rustls configs). Safe to call more than once.
pub fn install_default_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

pub fn load_certs(path: &Path) -> Result<Vec<CertificateDer<'static>>, String> {
    let certs: Vec<_> = CertificateDer::pem_file_iter(path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if certs.is_empty() {
        return Err(format!("{}: no certificates found", path.display()));
    }
    Ok(certs)
}

pub fn load_key(path: &Path) -> Result<PrivateKeyDer<'static>, String> {
    PrivateKeyDer::from_pem_file(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Server config from PEM files. `alpn` is advertised as given (for HTTP:
/// `h2`, `http/1.1`).
pub fn server_config(cert: &Path, key: &Path, alpn: &[&[u8]]) -> Result<Arc<ServerConfig>, String> {
    server_config_with_clients(cert, key, alpn, &[])
}

/// [`server_config`] that also asks clients for a certificate signed by one
/// of `client_cas` (DER), for client-certificate login. A client without one
/// still connects (the API decides what it may do); a certificate that does
/// not chain to these CAs, or has expired, fails the handshake. No CAs: no
/// certificate is asked for.
pub fn server_config_with_clients(
    cert: &Path,
    key: &Path,
    alpn: &[&[u8]],
    client_cas: &[Vec<u8>],
) -> Result<Arc<ServerConfig>, String> {
    let builder = ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?;
    let builder = if client_cas.is_empty() {
        builder.with_no_client_auth()
    } else {
        let mut roots = rustls::RootCertStore::empty();
        for der in client_cas {
            roots.add(CertificateDer::from(der.clone())).map_err(|e| format!("client certificate CA: {e}"))?;
        }
        let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider())
            .allow_unauthenticated()
            .build()
            .map_err(|e| format!("client certificate CA: {e}"))?;
        builder.with_client_cert_verifier(verifier)
    };
    let mut cfg =
        builder.with_single_cert(load_certs(cert)?, load_key(key)?).map_err(|e| format!("{}: {e}", cert.display()))?;
    cfg.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    Ok(Arc::new(cfg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_files_are_reported() {
        let e = server_config(Path::new("/nope/cert.pem"), Path::new("/nope/key.pem"), &[]).unwrap_err();
        assert!(e.contains("cert.pem"), "{e}");
    }
}
