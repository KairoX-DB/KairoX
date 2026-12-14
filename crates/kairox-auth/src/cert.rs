//! Client-certificate login (ADR 0020).
//!
//! The HTTPS listener asks clients for a certificate signed by a trusted CA
//! that an administrator uploads (record `certauth`, shared by every node).
//! TLS verifies the chain; a verified certificate then maps to a local user
//! or an API key through a mapping (`certmap/<id>`) on its subject (the full
//! distinguished name, or the common name alone), a subject alternative
//! name (DNS name, e-mail, URI or IP address) or its SHA-256 fingerprint.
//!
//! Modes ([`CertMode`]): `off` (no certificates asked for), `optional`
//! (a mapped certificate signs the client in; passwords and API keys keep
//! working) and `required` (every API request must come with a trusted
//! certificate, except from the server itself; a password or key may still
//! name the principal).

use crate::security::{ADMIN_USER, Principal, Security, hex, lock, now_ms, random_token, sha};
use crate::{ManageError, security};
use kairox_core::Error;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;

pub(crate) const KEY_CERTAUTH: &str = "certauth";
pub(crate) const KEY_CERTMAP: &str = "certmap/";

/// Most mappings kept.
const MAX_MAPPINGS: usize = 10_000;
/// Largest CA bundle accepted.
const MAX_CA_BYTES: usize = 256 << 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CertMode {
    /// Certificates are not asked for.
    #[default]
    Off,
    /// A mapped certificate signs the client in; other sign-ins work too.
    Optional,
    /// Every API request needs a trusted certificate (except from the
    /// server itself).
    Required,
}

/// The CA and the mode, as stored.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CertAuth {
    #[serde(default)]
    pub mode: CertMode,
    /// PEM bundle of the CA certificates client certificates must chain to.
    #[serde(default)]
    pub ca_pem: String,
    /// Milliseconds since the epoch.
    #[serde(default)]
    pub updated: i64,
}

impl CertAuth {
    /// Certificates are asked for: a mode other than `off` and a CA.
    pub fn active(&self) -> bool {
        self.mode != CertMode::Off && !self.ca_pem.trim().is_empty()
    }

    /// DER of every CA certificate in the bundle.
    pub fn ca_ders(&self) -> Vec<Vec<u8>> {
        pem_ders(&self.ca_pem)
    }
}

/// Which part of a certificate a mapping compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CertField {
    /// The subject: a full distinguished name (`CN=line1, O=Plant`) or,
    /// without `=`, the common name alone.
    Subject,
    /// A subject alternative name: DNS name, e-mail, URI or IP address.
    San,
    /// SHA-256 of the certificate (hex, colons allowed).
    Fingerprint,
}

/// Who a mapped certificate signs in as.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum CertTarget {
    User(String),
    /// An API key, by id.
    ApiKey(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CertMapping {
    pub id: String,
    pub field: CertField,
    pub value: String,
    pub target: CertTarget,
    /// Milliseconds since the epoch.
    pub created: i64,
}

/// What a certificate says about its holder.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CertInfo {
    pub subject: String,
    pub common_name: String,
    pub sans: Vec<String>,
    pub issuer: String,
    /// Hex SHA-256 of the DER.
    pub fingerprint: String,
    /// Milliseconds since the epoch.
    pub not_after: i64,
    pub is_ca: bool,
}

/// The DER of each `CERTIFICATE` block of a PEM text.
pub fn pem_ders(pem: &str) -> Vec<Vec<u8>> {
    x509_parser::pem::Pem::iter_from_buffer(pem.as_bytes())
        .filter_map(|p| p.ok())
        .filter(|p| p.label == "CERTIFICATE")
        .map(|p| p.contents)
        .collect()
}

/// Read a DER certificate.
pub fn inspect(der: &[u8]) -> Result<CertInfo, String> {
    use x509_parser::extensions::GeneralName;
    let (_, c) = x509_parser::parse_x509_certificate(der).map_err(|e| format!("not a certificate: {e}"))?;
    let common_name =
        c.subject().iter_common_name().next().and_then(|cn| cn.as_str().ok()).unwrap_or_default().to_string();
    let mut sans = vec![];
    if let Ok(Some(ext)) = c.subject_alternative_name() {
        for n in &ext.value.general_names {
            match n {
                GeneralName::DNSName(s) | GeneralName::RFC822Name(s) | GeneralName::URI(s) => sans.push(s.to_string()),
                GeneralName::IPAddress(b) => match b.len() {
                    4 => sans.push(std::net::Ipv4Addr::new(b[0], b[1], b[2], b[3]).to_string()),
                    16 => {
                        let mut a = [0u8; 16];
                        a.copy_from_slice(b);
                        sans.push(std::net::Ipv6Addr::from(a).to_string());
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }
    Ok(CertInfo {
        subject: c.subject().to_string(),
        common_name,
        sans,
        issuer: c.issuer().to_string(),
        fingerprint: hex(&sha(der)),
        not_after: c.validity().not_after.timestamp().saturating_mul(1000),
        is_ca: c.is_ca(),
    })
}

/// `CN = a ,O=b` -> `cn=a,o=b`: attribute names lowercased, spaces around
/// separators dropped; values kept as written.
fn norm_dn(dn: &str) -> String {
    dn.split(',')
        .map(|part| match part.split_once('=') {
            Some((k, v)) => format!("{}={}", k.trim().to_lowercase(), v.trim()),
            None => part.trim().to_string(),
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn norm_fingerprint(f: &str) -> String {
    f.chars().filter(|c| c.is_ascii_hexdigit()).collect::<String>().to_lowercase()
}

impl CertMapping {
    pub fn matches(&self, c: &CertInfo) -> bool {
        let v = self.value.trim();
        match self.field {
            CertField::Fingerprint => norm_fingerprint(v) == c.fingerprint,
            CertField::Subject if v.contains('=') => norm_dn(v) == norm_dn(&c.subject),
            CertField::Subject => !c.common_name.is_empty() && v == c.common_name,
            CertField::San => c.sans.iter().any(|s| s.eq_ignore_ascii_case(v)),
        }
    }

    /// `subject 'CN=line1'`.
    pub fn text(&self) -> String {
        let f = match self.field {
            CertField::Subject => "subject",
            CertField::San => "alternative name",
            CertField::Fingerprint => "fingerprint",
        };
        format!("{f} '{}'", self.value)
    }
}

/// The answer for one presented certificate.
#[derive(Debug, Clone)]
pub struct CertLogin {
    pub info: CertInfo,
    /// The mapping that matched, if any.
    pub mapping: Option<CertMapping>,
    /// Whom it signs in as; `None` when unmapped or the target is gone or
    /// disabled.
    pub principal: Option<Principal>,
}

/// Parsed certificates by fingerprint, so a request does not parse X.509.
#[derive(Default)]
pub(crate) struct InfoCache(Mutex<HashMap<[u8; 32], CertInfo>>);

impl InfoCache {
    fn get(&self, der: &[u8]) -> Result<CertInfo, String> {
        let h = sha(der);
        if let Some(i) = lock(&self.0).get(&h) {
            return Ok(i.clone());
        }
        let info = inspect(der)?;
        let mut m = lock(&self.0);
        if m.len() >= 1000 {
            m.clear();
        }
        m.insert(h, info.clone());
        Ok(info)
    }
}

type R<T> = std::result::Result<T, ManageError>;

fn json<T: Serialize>(v: &T) -> R<String> {
    serde_json::to_string(v).map_err(|e| ManageError::Storage(Error::Storage(e.to_string())))
}

impl Security {
    /// The CA and mode in force.
    pub fn cert_auth(&self) -> CertAuth {
        self.read().cert.clone()
    }

    /// Change the mode and/or the CA bundle (`Some("")` removes it). The CA
    /// must hold at least one certificate.
    pub async fn set_cert_auth(&self, mode: Option<CertMode>, ca_pem: Option<String>) -> R<CertAuth> {
        let mut c = self.cert_auth();
        if let Some(pem) = ca_pem {
            let pem = pem.trim().to_string();
            if pem.len() > MAX_CA_BYTES {
                return Err(ManageError::Invalid(format!("the CA file may be at most {} KiB", MAX_CA_BYTES >> 10)));
            }
            if !pem.is_empty() {
                let ders = pem_ders(&pem);
                if ders.is_empty() {
                    return Err(ManageError::Invalid(
                        "no certificate found: upload the CA certificate as PEM (-----BEGIN CERTIFICATE-----)".into(),
                    ));
                }
                for d in &ders {
                    inspect(d).map_err(ManageError::Invalid)?;
                }
            }
            c.ca_pem = pem;
        }
        if let Some(m) = mode {
            c.mode = m;
        }
        if c.mode != CertMode::Off && c.ca_pem.is_empty() {
            return Err(ManageError::Invalid("upload the CA that signs the client certificates first".into()));
        }
        c.updated = now_ms();
        self.store.put(KEY_CERTAUTH, &json(&c)?).await?;
        self.write().cert = c.clone();
        Ok(c)
    }

    pub fn list_cert_mappings(&self) -> Vec<CertMapping> {
        self.read().cert_maps.clone()
    }

    pub async fn create_cert_mapping(&self, field: CertField, value: &str, target: CertTarget) -> R<CertMapping> {
        let value = value.trim();
        if value.is_empty() || value.len() > 1024 || value.chars().any(|c| c.is_control()) {
            return Err(ManageError::Invalid("the value must be 1 to 1024 characters".into()));
        }
        if field == CertField::Fingerprint && norm_fingerprint(value).len() != 64 {
            return Err(ManageError::Invalid("a SHA-256 fingerprint has 64 hex digits".into()));
        }
        {
            let c = self.read();
            match &target {
                CertTarget::User(n) if n == ADMIN_USER => {
                    return Err(ManageError::Invalid(
                        "the built-in admin signs in with its password; map the certificate to an administrator user"
                            .into(),
                    ));
                }
                CertTarget::User(n) if !c.users.contains_key(n) => {
                    return Err(ManageError::Invalid(format!("no such user: {n}")));
                }
                CertTarget::ApiKey(id) if !c.keys.values().any(|k| &k.id == id) => {
                    return Err(ManageError::Invalid(format!("no such api key: {id}")));
                }
                _ => {}
            }
            if c.cert_maps.len() >= MAX_MAPPINGS {
                return Err(ManageError::Invalid(format!("at most {MAX_MAPPINGS} certificate mappings")));
            }
            if c.cert_maps.iter().any(|m| m.field == field && m.value == value) {
                return Err(ManageError::Invalid("a mapping for this certificate already exists".into()));
            }
        }
        let m = CertMapping {
            id: hex(&sha(random_token(16).as_bytes())[..6]),
            field,
            value: value.to_string(),
            target,
            created: now_ms(),
        };
        self.store.put(&format!("{KEY_CERTMAP}{}", m.id), &json(&m)?).await?;
        self.write().cert_maps.push(m.clone());
        Ok(m)
    }

    pub async fn delete_cert_mapping(&self, id: &str) -> R<CertMapping> {
        let m = self.read().cert_maps.iter().find(|m| m.id == id).cloned();
        let Some(m) = m else {
            return Err(ManageError::NotFound(format!("no such certificate mapping: {id}")));
        };
        self.store.delete(&format!("{KEY_CERTMAP}{id}")).await?;
        self.write().cert_maps.retain(|x| x.id != id);
        Ok(m)
    }

    /// Delete the mappings to a user or key that is gone.
    pub(crate) async fn delete_cert_mappings_of(&self, target: &CertTarget) -> R<()> {
        let ids: Vec<String> =
            self.read().cert_maps.iter().filter(|m| &m.target == target).map(|m| m.id.clone()).collect();
        for id in ids {
            self.delete_cert_mapping(&id).await?;
        }
        Ok(())
    }

    /// Who a verified client certificate (DER) signs in as. Fingerprint
    /// mappings win over subject mappings, which win over alternative names.
    pub fn cert_login(&self, der: &[u8]) -> Result<CertLogin, String> {
        let info = self.cert_infos.get(der)?;
        let c = self.read();
        let pick = |field| c.cert_maps.iter().find(|m| m.field == field && m.matches(&info));
        let mapping =
            pick(CertField::Fingerprint).or_else(|| pick(CertField::Subject)).or_else(|| pick(CertField::San)).cloned();
        let principal = mapping.as_ref().and_then(|m| match &m.target {
            CertTarget::User(n) => c
                .users
                .get(n)
                .filter(|u| !u.user.disabled)
                .map(|u| Principal::User { name: u.user.name.clone(), admin: u.user.admin }),
            CertTarget::ApiKey(id) => c
                .keys
                .values()
                .find(|k| &k.id == id)
                .map(|k| Principal::ApiKey { id: k.id.clone(), rules: k.clone().normalized().rules }),
        });
        drop(c);
        Ok(CertLogin { info, mapping, principal })
    }
}

/// Parse a stored record (used by [`Security::reload`]).
pub(crate) fn load(cache: &mut security::Cache, k: &str, v: &str) {
    if k == KEY_CERTAUTH {
        match serde_json::from_str(v) {
            Ok(c) => cache.cert = c,
            Err(e) => tracing::error!(key = %k, error = %e, "security: bad record"),
        }
    } else if k.starts_with(KEY_CERTMAP) {
        match serde_json::from_str(v) {
            Ok(m) => cache.cert_maps.push(m),
            Err(e) => tracing::error!(key = %k, error = %e, "security: bad record"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AccessMode;
    use crate::accounts::NewUser;
    use crate::store::MemorySecretStore;
    use std::sync::Arc;

    fn ca_and_client(cn: &str, san: &str) -> (String, Vec<u8>) {
        let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        ca_params.distinguished_name.push(rcgen::DnType::CommonName, "Plant CA");
        let ca_key = rcgen::KeyPair::generate().unwrap();
        let ca = ca_params.self_signed(&ca_key).unwrap();
        let issuer = rcgen::Issuer::new(ca_params, ca_key);
        let mut p = rcgen::CertificateParams::new(vec![san.to_string()]).unwrap();
        p.distinguished_name.push(rcgen::DnType::CommonName, cn);
        p.distinguished_name.push(rcgen::DnType::OrganizationName, "Plant");
        let key = rcgen::KeyPair::generate().unwrap();
        let leaf = p.signed_by(&key, &issuer).unwrap();
        (ca.pem(), leaf.der().to_vec())
    }

    #[tokio::test]
    async fn mappings_sign_in_users_and_keys() {
        let s = Security::open(AccessMode::Authenticated, Arc::new(MemorySecretStore::default())).await;
        let (ca, der) = ca_and_client("line1-collector", "line1.plant.local");
        assert!(s.set_cert_auth(Some(CertMode::Optional), None).await.is_err(), "needs a CA");
        assert!(s.set_cert_auth(None, Some("garbage".into())).await.is_err());
        let c = s.set_cert_auth(Some(CertMode::Optional), Some(ca)).await.unwrap();
        assert!(c.active() && c.ca_ders().len() == 1);

        let info = inspect(&der).unwrap();
        assert_eq!(info.common_name, "line1-collector");
        assert_eq!(info.sans, vec!["line1.plant.local".to_string()]);
        assert!(info.subject.contains("CN=line1-collector"), "{}", info.subject);
        assert!(s.cert_login(&der).unwrap().principal.is_none(), "unmapped");

        s.create_user(NewUser {
            name: "op".into(),
            password: "a long password".into(),
            admin: false,
            groups: vec![],
            full_name: String::new(),
        })
        .await
        .unwrap();
        let (key, _) = s.create_key("collector", crate::Permission::Write, vec![]).await.unwrap();
        let user = CertTarget::User("op".into());
        assert!(s.create_cert_mapping(CertField::San, "x", CertTarget::User("nobody".into())).await.is_err());
        assert!(s.create_cert_mapping(CertField::Subject, "x", CertTarget::User("admin".into())).await.is_err());
        assert!(s.create_cert_mapping(CertField::Fingerprint, "abc", user.clone()).await.is_err());

        // By common name, by full subject, by alternative name.
        let m = s.create_cert_mapping(CertField::Subject, "line1-collector", user.clone()).await.unwrap();
        let l = s.cert_login(&der).unwrap();
        assert_eq!(l.principal, Some(Principal::User { name: "op".into(), admin: false }));
        s.delete_cert_mapping(&m.id).await.unwrap();
        let dn = info.subject.replace(", ", " , ").replace("CN=", "cn =");
        s.create_cert_mapping(CertField::Subject, &dn, user.clone()).await.unwrap();
        assert!(s.cert_login(&der).unwrap().principal.is_some(), "{dn}");
        // A fingerprint mapping wins over the subject.
        let fp: String = info
            .fingerprint
            .as_bytes()
            .chunks(2)
            .map(|c| std::str::from_utf8(c).unwrap().to_uppercase())
            .collect::<Vec<_>>()
            .join(":");
        s.create_cert_mapping(CertField::Fingerprint, &fp, CertTarget::ApiKey(key.id.clone())).await.unwrap();
        assert!(matches!(s.cert_login(&der).unwrap().principal, Some(Principal::ApiKey { .. })));
        // Revoking the key ends its certificate login (and the mapping).
        s.revoke_key(&key.id).await.unwrap();
        assert_eq!(s.cert_login(&der).unwrap().principal, Some(Principal::User { name: "op".into(), admin: false }));
        s.create_cert_mapping(CertField::San, "LINE1.plant.local", user.clone()).await.unwrap();
        // A disabled user cannot sign in by certificate.
        s.update_user("op", crate::UserUpdate { disabled: Some(true), ..Default::default() }).await.unwrap();
        assert!(s.cert_login(&der).unwrap().principal.is_none());
        // Records survive a reload.
        let n = s.list_cert_mappings().len();
        s.reload().await.unwrap();
        assert_eq!(s.list_cert_mappings().len(), n);
        assert_eq!(s.cert_auth().mode, CertMode::Optional);
        s.delete_user("op").await.unwrap();
        assert!(s.list_cert_mappings().is_empty(), "mappings of a deleted user go too");
    }
}
