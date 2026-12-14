//! Configuration and security backup.
//!
//! One file holds every security record (the admin password hash, API key
//! hashes and whatever later phases add: users, ACL rules, rollups) and the
//! node's config file. It is encrypted with AES-256-GCM under a key derived
//! from the passphrase with Argon2id, so it is safe to store off the
//! server; without the passphrase it cannot be read or restored.
//!
//! File layout: `KXBACKUP1`, 16-byte salt, 12-byte nonce, ciphertext (with
//! the GCM tag). The plaintext is JSON: `{kind, version, kairox, created,
//! records: {key: value}, config}`.
//!
//! [`restore`] decrypts a file, compares it with the current records and,
//! only when asked, replaces them (records missing from the file are
//! deleted). The config file is shown, never written: settings that live in
//! the config file are restored by copying it into place.

use crate::crypt::derive;
use crate::{Ctx, Outcome, SubmitError, describe, now_ms, random_bytes};
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use kairox_auth::SecretStore;
use kairox_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

const MAGIC: &[u8] = b"KXBACKUP1";
const SALT: usize = 16;
const NONCE: usize = 12;
pub const MIN_PASSPHRASE: usize = 12;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BackupSpec {
    /// Encrypts the file. Kept in memory only, never stored or returned.
    #[serde(default, skip_serializing)]
    pub passphrase: String,
    /// Include the node's config file (it may hold the Cassandra password).
    #[serde(default = "yes")]
    pub include_config: bool,
}

fn yes() -> bool {
    true
}

pub fn check_passphrase(p: &str) -> std::result::Result<(), String> {
    if p.chars().count() < MIN_PASSPHRASE {
        return Err(format!("the passphrase must be at least {MIN_PASSPHRASE} characters"));
    }
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
struct Bundle {
    kind: String,
    version: u32,
    kairox: String,
    created: i64,
    records: BTreeMap<String, String>,
    config: Option<String>,
}

pub async fn encrypt(plain: &[u8], pass: &str) -> Result<Vec<u8>> {
    let salt = random_bytes::<SALT>();
    let nonce = random_bytes::<NONCE>();
    let key = derive(pass, &salt).await?;
    let ct = Aes256Gcm::new(&key.into())
        .encrypt(&Nonce::from(nonce), plain)
        .map_err(|_| Error::Storage("encryption failed".into()))?;
    Ok([MAGIC, &salt, &nonce, &ct].concat())
}

pub async fn decrypt(file: &[u8], pass: &str) -> std::result::Result<Vec<u8>, SubmitError> {
    let bad = || SubmitError::Invalid("not a KairoX backup file".into());
    let rest = file.strip_prefix(MAGIC).ok_or_else(bad)?;
    if rest.len() < SALT + NONCE + 16 {
        return Err(bad());
    }
    let (salt, rest) = rest.split_at(SALT);
    let (nonce, ct) = rest.split_at(NONCE);
    let nonce = Nonce::try_from(nonce).map_err(|_| bad())?;
    let key = derive(pass, salt).await?;
    Aes256Gcm::new(&key.into())
        .decrypt(&nonce, ct)
        .map_err(|_| SubmitError::Invalid("wrong passphrase, or the file is damaged".into()))
}

pub(crate) async fn run(ctx: &Ctx, pass: &str) -> Result<Outcome> {
    let records: BTreeMap<String, String> = ctx.security_records().list().await?.into_iter().collect();
    let JobSpecView { include_config } = JobSpecView::of(ctx);
    let bundle = Bundle {
        kind: "kairox-config-backup".into(),
        version: 1,
        kairox: env!("CARGO_PKG_VERSION").into(),
        created: now_ms(),
        config: if include_config { ctx.config_text().map(str::to_string) } else { None },
        records,
    };
    let plain = serde_json::to_vec(&bundle).expect("json");
    let file = encrypt(&plain, pass).await?;
    let path = ctx.dir().join(format!("kairox-config-{}.kxbackup", bundle.created));
    std::fs::write(&path, file)?;
    Ok(Outcome {
        files: vec![describe(&path)?],
        summary: json!({"records": bundle.records.len(), "config_included": bundle.config.is_some()}),
    })
}

/// The backup options of the running job.
struct JobSpecView {
    include_config: bool,
}

impl JobSpecView {
    fn of(ctx: &Ctx) -> Self {
        let include_config = match ctx.jobs.get(&ctx.id).map(|j| j.spec) {
            Some(crate::JobSpec::ConfigBackup(b)) => b.include_config,
            _ => true,
        };
        JobSpecView { include_config }
    }
}

/// What a restore changes (record keys only; values stay secret).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestoreReport {
    pub created: i64,
    pub kairox: String,
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub removed: Vec<String>,
    pub unchanged: usize,
    /// The config file in the backup, to copy into place by hand.
    pub config: Option<String>,
    pub applied: bool,
}

/// Decrypt `file` and compare it with `records`; replace them when `apply`.
pub async fn restore(
    records: &dyn SecretStore,
    file: &[u8],
    pass: &str,
    apply: bool,
) -> std::result::Result<RestoreReport, SubmitError> {
    let plain = decrypt(file, pass).await?;
    let b: Bundle = serde_json::from_slice(&plain)
        .ok()
        .filter(|b: &Bundle| b.kind == "kairox-config-backup")
        .ok_or_else(|| SubmitError::Invalid("not a KairoX configuration backup".into()))?;
    if b.version > 1 {
        return Err(SubmitError::Invalid(format!("backup format {} is newer than this KairoX", b.version)));
    }
    let current: BTreeMap<String, String> = records.list().await?.into_iter().collect();
    let mut r = RestoreReport {
        created: b.created,
        kairox: b.kairox,
        added: vec![],
        changed: vec![],
        removed: vec![],
        unchanged: 0,
        config: b.config,
        applied: false,
    };
    for (k, v) in &b.records {
        match current.get(k) {
            None => r.added.push(k.clone()),
            Some(c) if c != v => r.changed.push(k.clone()),
            Some(_) => r.unchanged += 1,
        }
    }
    r.removed = current.keys().filter(|k| !b.records.contains_key(*k)).cloned().collect();
    if apply {
        for k in r.added.iter().chain(&r.changed) {
            records.put(k, &b.records[k]).await?;
        }
        for k in &r.removed {
            records.delete(k).await?;
        }
        r.applied = true;
    }
    Ok(r)
}
