//! A certificate KairoX makes for itself, so HTTPS works with one switch.
//!
//! The certificate and key live in `<data_dir>/tls/` and are kept across
//! restarts, so its fingerprint stays the same and clients that trust it
//! keep working. A new one is made only when the files are missing or
//! unreadable, when it expires within [`RENEW_DAYS`], or when this server
//! has a name or address the old one does not list.

use rustls::pki_types::CertificateDer;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

/// Days a new certificate is valid: the most Apple devices accept.
pub const VALID_DAYS: i64 = 825;
/// Make a new certificate when the old one has fewer days left.
pub const RENEW_DAYS: i64 = 30;

pub const CERT_FILE: &str = "self-signed.pem";
pub const KEY_FILE: &str = "self-signed.key";
const META_FILE: &str = "self-signed.json";

/// The certificate in use.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SelfSigned {
    pub cert_file: PathBuf,
    pub key_file: PathBuf,
    /// SHA-256 of the certificate, as browsers show it (`AB:CD:...`).
    pub fingerprint: String,
    /// Host names and addresses the certificate is valid for.
    pub names: Vec<String>,
    /// Last day it is valid (UTC, `YYYY-MM-DD`).
    pub valid_until: String,
    /// True when this call made it.
    #[serde(skip)]
    pub created: bool,
}

#[derive(Serialize, Deserialize)]
struct Meta {
    names: Vec<String>,
    valid_until: String,
}

/// Names for this machine: localhost, its host name and its IPv4
/// addresses, then `extra` (names or addresses the admin added, such as
/// the address of a Docker host or a DNS alias). Sorted, no duplicates.
pub fn default_names(extra: &[String]) -> Vec<String> {
    let mut names: BTreeSet<String> = ["localhost", "127.0.0.1", "::1"].into_iter().map(String::from).collect();
    if let Ok(h) = sysinfo::System::host_name() {
        let h = h.trim().to_ascii_lowercase();
        if !h.is_empty() && h != "localhost" {
            names.insert(h);
        }
    }
    if let Ok(nets) = sysinfo::Networks::new_with_refreshed_list() {
        for data in nets.values() {
            for n in data.ip_networks() {
                // IPv6 addresses often rotate (privacy addresses), which
                // would make a new certificate at every start; add stable
                // ones by hand.
                if let IpAddr::V4(a) = n.addr
                    && !a.is_loopback()
                    && !a.is_link_local()
                    && !a.is_unspecified()
                {
                    names.insert(a.to_string());
                }
            }
        }
    }
    for e in extra {
        let e = e.trim().to_ascii_lowercase();
        if !e.is_empty() {
            names.insert(e);
        }
    }
    names.into_iter().collect()
}

/// `AB:CD:...`, the SHA-256 of a DER certificate.
pub fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

/// Fingerprint of the first certificate in a PEM file.
pub fn file_fingerprint(path: &Path) -> Result<String, String> {
    let certs: Vec<CertificateDer<'static>> = super::load_certs(path)?;
    Ok(fingerprint(&certs[0]))
}

/// The certificate in `dir`, made or renewed as needed for `names`.
pub fn ensure(dir: &Path, names: &[String]) -> Result<SelfSigned, String> {
    let days = jiff::Timestamp::now().as_second().div_euclid(86_400);
    let today = jiff::civil::date(1970, 1, 1)
        .checked_add(jiff::Span::new().days(days))
        .map_err(|e| format!("today's date: {e}"))?;
    ensure_at(dir, names, today)
}

fn ensure_at(dir: &Path, names: &[String], today: jiff::civil::Date) -> Result<SelfSigned, String> {
    let cert_file = dir.join(CERT_FILE);
    let key_file = dir.join(KEY_FILE);
    if let Some(existing) = reusable(dir, names, today) {
        return Ok(existing);
    }
    let wanted: BTreeSet<&str> = names.iter().map(String::as_str).collect();
    let names: Vec<String> = wanted.into_iter().map(String::from).collect();
    if names.is_empty() {
        return Err("a certificate needs at least one host name".into());
    }
    let mut params = rcgen::CertificateParams::new(names.clone()).map_err(|e| format!("certificate names: {e}"))?;
    let host = names.iter().find(|n| n.parse::<IpAddr>().is_err() && *n != "localhost").unwrap_or(&names[0]);
    params.distinguished_name.push(rcgen::DnType::CommonName, host.clone());
    params.distinguished_name.push(rcgen::DnType::OrganizationName, "KairoX (self-signed)");
    let start = today.yesterday().map_err(|e| e.to_string())?;
    let end = today.checked_add(jiff::Span::new().days(VALID_DAYS)).map_err(|e| e.to_string())?;
    params.not_before = rcgen::date_time_ymd(start.year().into(), start.month() as u8, start.day() as u8);
    params.not_after = rcgen::date_time_ymd(end.year().into(), end.month() as u8, end.day() as u8);
    params.is_ca = rcgen::IsCa::ExplicitNoCa;
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let key = rcgen::KeyPair::generate().map_err(|e| format!("make key: {e}"))?;
    let cert = params.self_signed(&key).map_err(|e| format!("make certificate: {e}"))?;

    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    write_private(&key_file, key.serialize_pem().as_bytes())?;
    write_atomic(&cert_file, cert.pem().as_bytes())?;
    let meta = Meta { names: names.clone(), valid_until: end.to_string() };
    write_atomic(&dir.join(META_FILE), &serde_json::to_vec_pretty(&meta).unwrap_or_default())?;
    Ok(SelfSigned {
        cert_file,
        key_file,
        fingerprint: fingerprint(cert.der()),
        names,
        valid_until: end.to_string(),
        created: true,
    })
}

/// The saved certificate, if it is still good for `names`.
fn reusable(dir: &Path, names: &[String], today: jiff::civil::Date) -> Option<SelfSigned> {
    let meta: Meta = serde_json::from_slice(&std::fs::read(dir.join(META_FILE)).ok()?).ok()?;
    let until: jiff::civil::Date = meta.valid_until.parse().ok()?;
    if today.checked_add(jiff::Span::new().days(RENEW_DAYS)).ok()? >= until {
        return None;
    }
    let have: BTreeSet<&str> = meta.names.iter().map(String::as_str).collect();
    if !names.iter().all(|n| have.contains(n.as_str())) {
        return None;
    }
    let cert_file = dir.join(CERT_FILE);
    let key_file = dir.join(KEY_FILE);
    // Both files must load, or a new pair is made.
    super::load_key(&key_file).ok()?;
    let fingerprint = file_fingerprint(&cert_file).ok()?;
    Some(SelfSigned {
        cert_file,
        key_file,
        fingerprint,
        names: meta.names,
        valid_until: meta.valid_until,
        created: false,
    })
}

/// What the saved certificate in `dir` is, without making one.
pub fn describe(dir: &Path) -> Option<SelfSigned> {
    let meta: Meta = serde_json::from_slice(&std::fs::read(dir.join(META_FILE)).ok()?).ok()?;
    let cert_file = dir.join(CERT_FILE);
    let fingerprint = file_fingerprint(&cert_file).ok()?;
    Some(SelfSigned {
        cert_file,
        key_file: dir.join(KEY_FILE),
        fingerprint,
        names: meta.names,
        valid_until: meta.valid_until,
        created: false,
    })
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Like [`write_atomic`], readable by the owner only.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    f.write_all(bytes).and_then(|_| f.sync_all()).map_err(|e| format!("{}: {e}", tmp.display()))?;
    drop(f);
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn made_once_then_kept() {
        let dir = tempfile::tempdir().unwrap();
        let today: jiff::civil::Date = "2026-12-13".parse().unwrap();
        let a = ensure_at(dir.path(), &names(&["localhost", "10.0.0.5", "kx.example"]), today).unwrap();
        assert!(a.created);
        assert_eq!(a.valid_until, "2029-03-17");
        assert_eq!(a.fingerprint.len(), 32 * 3 - 1);
        // Loads as an HTTPS certificate.
        super::super::server_config(&a.cert_file, &a.key_file, &[]).unwrap();
        // Same names, or fewer: the same certificate.
        let b = ensure_at(dir.path(), &names(&["localhost"]), today).unwrap();
        assert!(!b.created);
        assert_eq!(a.fingerprint, b.fingerprint);
        assert_eq!(describe(dir.path()).unwrap().fingerprint, a.fingerprint);
        // A new address: a new certificate that lists it.
        let c = ensure_at(dir.path(), &names(&["localhost", "10.0.0.6"]), today).unwrap();
        assert!(c.created);
        assert_ne!(c.fingerprint, a.fingerprint);
        assert!(c.names.contains(&"10.0.0.6".to_string()));
    }

    #[test]
    fn renewed_before_expiry() {
        let dir = tempfile::tempdir().unwrap();
        let day = |s: &str| s.parse::<jiff::civil::Date>().unwrap();
        let a = ensure_at(dir.path(), &names(&["localhost"]), day("2026-01-01")).unwrap();
        let b = ensure_at(dir.path(), &names(&["localhost"]), day("2028-01-01")).unwrap();
        assert!(!b.created);
        let c = ensure_at(dir.path(), &names(&["localhost"]), day("2028-03-20")).unwrap();
        assert!(c.created);
        assert_ne!(a.fingerprint, c.fingerprint);
    }

    #[test]
    fn broken_files_are_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let today: jiff::civil::Date = "2026-12-13".parse().unwrap();
        ensure_at(dir.path(), &names(&["localhost"]), today).unwrap();
        std::fs::write(dir.path().join(KEY_FILE), "junk").unwrap();
        assert!(ensure_at(dir.path(), &names(&["localhost"]), today).unwrap().created);
    }

    #[test]
    fn default_names_include_localhost_and_extras() {
        let n = default_names(&names(&[" KX.Example ", ""]));
        for want in ["localhost", "127.0.0.1", "::1", "kx.example"] {
            assert!(n.contains(&want.to_string()), "{n:?}");
        }
    }
}
