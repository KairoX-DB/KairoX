//! TLS and SASL to the brokers (ADR 0020).
//!
//! ```toml
//! [kafka.tls]
//! enabled = true
//! ca_file = "/etc/kairox/tls/kafka-ca.pem"   # optional: else the system's trusted CAs
//! cert_file = "/etc/kairox/tls/client.pem"   # optional: client certificate (mutual TLS)
//! key_file = "/etc/kairox/tls/client.key"
//!
//! [kafka.sasl]
//! mechanism = "scram-sha-512"                # none (default), plain, scram-sha-256, scram-sha-512
//! username = "kairox"
//! password = "..."                           # or KAIROX_KAFKA_SASL_PASSWORD
//! ```
//!
//! SASL runs over TLS when both are on (`SASL_SSL`), else over plain TCP
//! (`SASL_PLAINTEXT`). PLAIN sends the password as is, so KairoX warns when
//! it is used without TLS.

use kairox_core::{Error, Result};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ClientConfig, RootCertStore};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// `[kafka.tls]`.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct KafkaTls {
    /// Encrypt the connection to the brokers. Default false.
    pub enabled: bool,
    /// CA that signed the broker certificates (PEM). Unset: the system's
    /// trusted CAs (managed Kafka services).
    pub ca_file: Option<PathBuf>,
    /// Client certificate (PEM), for brokers that ask for one.
    pub cert_file: Option<PathBuf>,
    /// Private key of the client certificate (PEM).
    pub key_file: Option<PathBuf>,
}

fn bad(path: &Path, e: impl std::fmt::Display) -> Error {
    Error::Unavailable(format!("kafka tls: {}: {e}", path.display()))
}

fn certs(path: &Path) -> Result<Vec<CertificateDer<'static>>> {
    let v: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(path)
        .map_err(|e| bad(path, e))?
        .collect::<std::result::Result<_, _>>()
        .map_err(|e| bad(path, e))?;
    if v.is_empty() {
        return Err(bad(path, "no certificate found (PEM, -----BEGIN CERTIFICATE-----)"));
    }
    Ok(v)
}

impl KafkaTls {
    pub(crate) fn problems(&self) -> Vec<(&'static str, String)> {
        let mut p = vec![];
        if self.enabled && self.cert_file.is_some() != self.key_file.is_some() {
            let key = if self.cert_file.is_some() { "kafka.tls.key_file" } else { "kafka.tls.cert_file" };
            p.push((key, "A client certificate needs both the certificate file and the key file.".into()));
        }
        p
    }

    /// The rustls config for the brokers: the CA file or the system's CAs,
    /// and the client certificate when given.
    pub fn client_config(&self) -> Result<Arc<ClientConfig>> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut roots = RootCertStore::empty();
        match &self.ca_file {
            Some(f) => {
                let (added, _) = roots.add_parsable_certificates(certs(f)?);
                if added == 0 {
                    return Err(bad(f, "no usable CA certificate"));
                }
            }
            None => {
                let found = rustls_native_certs::load_native_certs();
                roots.add_parsable_certificates(found.certs);
                if roots.is_empty() {
                    return Err(Error::Unavailable(
                        "kafka tls: no trusted CAs on this system; set the CA certificate file".into(),
                    ));
                }
            }
        }
        let builder = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| Error::Unavailable(format!("kafka tls: {e}")))?
            .with_root_certificates(roots);
        let cfg = match (&self.cert_file, &self.key_file) {
            (Some(c), Some(k)) => {
                let key = PrivateKeyDer::from_pem_file(k).map_err(|e| bad(k, e))?;
                builder.with_client_auth_cert(certs(c)?, key).map_err(|e| bad(c, e))?
            }
            (None, None) => builder.with_no_client_auth(),
            _ => return Err(Error::Unavailable("kafka tls: cert_file and key_file go together".into())),
        };
        Ok(Arc::new(cfg))
    }
}

/// SASL mechanism.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
pub enum SaslMechanism {
    #[default]
    #[serde(rename = "none")]
    None,
    #[serde(rename = "plain")]
    Plain,
    #[serde(rename = "scram-sha-256")]
    ScramSha256,
    #[serde(rename = "scram-sha-512")]
    ScramSha512,
}

impl SaslMechanism {
    pub fn label(self) -> &'static str {
        match self {
            SaslMechanism::None => "none",
            SaslMechanism::Plain => "PLAIN",
            SaslMechanism::ScramSha256 => "SCRAM-SHA-256",
            SaslMechanism::ScramSha512 => "SCRAM-SHA-512",
        }
    }
}

/// `[kafka.sasl]`.
#[derive(Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct KafkaSasl {
    pub mechanism: SaslMechanism,
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for KafkaSasl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KafkaSasl")
            .field("mechanism", &self.mechanism)
            .field("username", &self.username)
            .field("password", &if self.password.is_empty() { "" } else { "***" })
            .finish()
    }
}

impl KafkaSasl {
    pub(crate) fn problems(&self) -> Vec<(&'static str, String)> {
        let mut p = vec![];
        if self.mechanism != SaslMechanism::None {
            if self.username.trim().is_empty() {
                p.push(("kafka.sasl.username", "SASL sign-in needs a user name.".into()));
            }
            if self.password.is_empty() {
                p.push(("kafka.sasl.password", "SASL sign-in needs a password.".into()));
            }
        }
        p
    }

    /// The rskafka SASL config; `None` without SASL.
    pub fn rskafka(&self) -> Option<rskafka::client::SaslConfig> {
        use rskafka::client::{Credentials, SaslConfig};
        let c = || Credentials::new(self.username.clone(), self.password.clone());
        match self.mechanism {
            SaslMechanism::None => None,
            SaslMechanism::Plain => Some(SaslConfig::Plain(c())),
            SaslMechanism::ScramSha256 => Some(SaslConfig::ScramSha256(c())),
            SaslMechanism::ScramSha512 => Some(SaslConfig::ScramSha512(c())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::KafkaConfig;

    fn pki(dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca_key = rcgen::KeyPair::generate().unwrap();
        let ca = ca_params.self_signed(&ca_key).unwrap();
        let issuer = rcgen::Issuer::new(ca_params, ca_key);
        let key = rcgen::KeyPair::generate().unwrap();
        let leaf = rcgen::CertificateParams::new(vec!["kairox".to_string()]).unwrap().signed_by(&key, &issuer).unwrap();
        let (a, b, c) = (dir.join("ca.pem"), dir.join("client.pem"), dir.join("client.key"));
        std::fs::write(&a, ca.pem()).unwrap();
        std::fs::write(&b, leaf.pem()).unwrap();
        std::fs::write(&c, key.serialize_pem()).unwrap();
        (a, b, c)
    }

    #[test]
    fn toml_and_checks() {
        let cfg: KafkaConfig = toml::from_str(
            r#"
            enabled = true
            brokers = ["k:9093"]
            [tls]
            enabled = true
            ca_file = "/x/ca.pem"
            [sasl]
            mechanism = "scram-sha-512"
            username = "kairox"
            password = "pw"
            "#,
        )
        .unwrap();
        assert!(cfg.tls.enabled && cfg.tls.ca_file.is_some());
        assert_eq!(cfg.sasl.mechanism, SaslMechanism::ScramSha512);
        assert!(cfg.problems().is_empty(), "{:?}", cfg.problems());
        assert!(matches!(cfg.sasl.rskafka(), Some(rskafka::client::SaslConfig::ScramSha512(_))));
        assert!(!format!("{cfg:?}").contains("pw\""), "the password is not logged");

        let mut c = cfg.clone();
        c.sasl.password.clear();
        c.tls.cert_file = Some("/x/c.pem".into());
        let keys: Vec<&str> = c.problems().iter().map(|(k, _)| *k).collect();
        assert_eq!(keys, ["kafka.tls.key_file", "kafka.sasl.password"]);
        assert!(KafkaSasl::default().rskafka().is_none());
        for (m, want) in [("plain", SaslMechanism::Plain), ("scram-sha-256", SaslMechanism::ScramSha256)] {
            let s: KafkaSasl = toml::from_str(&format!("mechanism = \"{m}\"")).unwrap();
            assert_eq!(s.mechanism, want);
        }
        assert!(toml::from_str::<KafkaSasl>("mechanism = \"gssapi\"").is_err());
    }

    #[test]
    fn client_config_from_files() {
        let dir = tempfile::tempdir().unwrap();
        let (ca, cert, key) = pki(dir.path());
        let t = KafkaTls { enabled: true, ca_file: Some(ca.clone()), cert_file: None, key_file: None };
        t.client_config().unwrap();
        let mtls = KafkaTls { cert_file: Some(cert), key_file: Some(key.clone()), ..t.clone() };
        mtls.client_config().unwrap();
        let wrong = KafkaTls { ca_file: Some(key), ..t.clone() };
        assert!(wrong.client_config().unwrap_err().to_string().contains("no certificate"));
        let missing = KafkaTls { ca_file: Some(dir.path().join("nope.pem")), ..t };
        assert!(missing.client_config().is_err());
    }
}
