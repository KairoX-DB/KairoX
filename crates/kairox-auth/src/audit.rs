//! Audit log: who did what, when, from where, and whether it worked.
//!
//! Every change to security, data deletion, job, schedule, rollup and
//! setting is recorded, along with sign-ins (successful and failed) and
//! refused requests. Ordinary writes and queries are not (too many).
//!
//! Backends:
//! - [`FileAuditStore`]: JSON lines in the node's data directory, rotated
//!   at a size limit (memory backend, single node).
//! - Cassandra: table `kairos_security.audit_log`, one partition per day,
//!   rows expire after the retention period (in `kairox-server`).
//! - [`MemoryAuditStore`]: the newest events in memory (tests).

use async_trait::async_trait;
use kairox_core::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use tokio::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    /// Refused: bad credentials or not allowed.
    Denied,
    /// Allowed, but failed (bad input, storage error).
    Failed,
    /// Recorded before a change ran (`security.audit_required`); replaced
    /// by the result once it is known. An event still `pending` means the
    /// change was let through but its result could not be recorded.
    Pending,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Denied => "denied",
            Outcome::Failed => "failed",
            Outcome::Pending => "pending",
        }
    }

    pub fn parse(s: &str) -> Option<Outcome> {
        match s {
            "ok" => Some(Outcome::Ok),
            "denied" => Some(Outcome::Denied),
            "failed" => Some(Outcome::Failed),
            "pending" => Some(Outcome::Pending),
            _ => None,
        }
    }

    /// From an HTTP status code.
    pub fn from_status(code: u16) -> Outcome {
        match code {
            200..=399 => Outcome::Ok,
            401 | 403 => Outcome::Denied,
            _ => Outcome::Failed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEvent {
    /// Identifies the event when it is written twice: first as
    /// [`Outcome::Pending`] before a change, then with its result, which
    /// replaces the first (`security.audit_required`). Usually empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// Milliseconds since the epoch.
    pub time: i64,
    /// `admin`, `user:<name>`, `api_key:<id>` or `anonymous`.
    pub actor: String,
    /// Dotted name such as `user.create` or `auth.login`.
    pub action: String,
    /// What it acted on (a user name, key id, metric, path), may be empty.
    #[serde(default)]
    pub target: String,
    pub outcome: Outcome,
    /// Extra facts or the error, may be empty.
    #[serde(default)]
    pub detail: String,
    /// Client IP address, may be empty.
    #[serde(default)]
    pub source: String,
    /// The electronic signature the action was signed with, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<crate::esign::Signature>,
}

/// Which events to list, newest first.
#[derive(Debug, Clone)]
pub struct AuditQuery {
    /// Milliseconds since the epoch, inclusive.
    pub from: i64,
    pub to: i64,
    pub limit: usize,
    /// Exact actor.
    pub actor: Option<String>,
    /// Action prefix (`user.` or `user.create`).
    pub action: Option<String>,
    pub outcome: Option<Outcome>,
}

impl AuditQuery {
    pub fn matches(&self, e: &AuditEvent) -> bool {
        e.time >= self.from
            && e.time <= self.to
            && self.actor.as_deref().is_none_or(|a| e.actor == a)
            && self.action.as_deref().is_none_or(|a| e.action.starts_with(a))
            && self.outcome.is_none_or(|o| e.outcome == o)
    }
}

#[async_trait]
pub trait AuditStore: Send + Sync {
    /// Store an event. An event whose `id` (with its `time`) was stored
    /// before replaces that one.
    async fn append(&self, e: &AuditEvent) -> Result<()>;
    /// Matching events, newest first, at most `q.limit`.
    async fn query(&self, q: &AuditQuery) -> Result<Vec<AuditEvent>>;
}

/// The newest events in memory.
pub struct MemoryAuditStore {
    max: usize,
    events: Mutex<VecDeque<AuditEvent>>,
}

impl MemoryAuditStore {
    pub fn new(max: usize) -> Self {
        MemoryAuditStore { max: max.max(1), events: Mutex::new(VecDeque::new()) }
    }
}

impl Default for MemoryAuditStore {
    fn default() -> Self {
        Self::new(10_000)
    }
}

#[async_trait]
impl AuditStore for MemoryAuditStore {
    async fn append(&self, e: &AuditEvent) -> Result<()> {
        let mut v = self.events.lock().await;
        if !e.id.is_empty()
            && let Some(old) = v.iter_mut().rev().find(|x| x.id == e.id && x.time == e.time)
        {
            *old = e.clone();
            return Ok(());
        }
        if v.len() >= self.max {
            v.pop_front();
        }
        v.push_back(e.clone());
        Ok(())
    }

    async fn query(&self, q: &AuditQuery) -> Result<Vec<AuditEvent>> {
        let v = self.events.lock().await;
        let mut out: Vec<AuditEvent> = v.iter().filter(|e| q.matches(e)).cloned().collect();
        newest_first(&mut out, q.limit);
        Ok(out)
    }
}

/// Keep only the last of the events written with the same id and time
/// (a pending event and its result), in file order.
fn last_of_each(v: Vec<AuditEvent>) -> Vec<AuditEvent> {
    if v.iter().all(|e| e.id.is_empty()) {
        return v;
    }
    let mut last = std::collections::HashMap::new();
    for (i, e) in v.iter().enumerate() {
        if !e.id.is_empty() {
            last.insert((e.id.clone(), e.time), i);
        }
    }
    v.into_iter()
        .enumerate()
        .filter(|(i, e)| e.id.is_empty() || last.get(&(e.id.clone(), e.time)) == Some(i))
        .map(|(_, e)| e)
        .collect()
}

fn newest_first(v: &mut Vec<AuditEvent>, limit: usize) {
    v.sort_by_key(|e| std::cmp::Reverse(e.time));
    v.truncate(limit);
}

/// JSON lines in `audit.jsonl`; at `max_bytes` the file becomes
/// `audit.1.jsonl` (replacing the older one), so at most twice `max_bytes`
/// are kept.
pub struct FileAuditStore {
    path: PathBuf,
    max_bytes: u64,
    lock: Mutex<()>,
}

impl FileAuditStore {
    pub fn new(path: impl Into<PathBuf>, max_bytes: u64) -> Self {
        FileAuditStore { path: path.into(), max_bytes: max_bytes.max(4096), lock: Mutex::new(()) }
    }

    fn rotated(&self) -> PathBuf {
        self.path.with_extension("1.jsonl")
    }

    fn read(path: &Path, q: &AuditQuery, out: &mut Vec<AuditEvent>) -> Result<()> {
        let f = match std::fs::File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        for line in std::io::BufReader::new(f).lines() {
            let line = line?;
            // A torn last line after a crash is skipped.
            if let Ok(e) = serde_json::from_str::<AuditEvent>(&line)
                && q.from <= e.time
                && e.time <= q.to
            {
                out.push(e);
            }
        }
        Ok(())
    }
}

#[async_trait]
impl AuditStore for FileAuditStore {
    async fn append(&self, e: &AuditEvent) -> Result<()> {
        let _g = self.lock.lock().await;
        let mut line = serde_json::to_string(e).map_err(|e| Error::Storage(e.to_string()))?;
        line.push('\n');
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        if std::fs::metadata(&self.path).is_ok_and(|m| m.len() + line.len() as u64 > self.max_bytes) {
            std::fs::rename(&self.path, self.rotated())?;
        }
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&self.path)?;
        f.write_all(line.as_bytes())?;
        f.sync_data()?;
        Ok(())
    }

    async fn query(&self, q: &AuditQuery) -> Result<Vec<AuditEvent>> {
        let _g = self.lock.lock().await;
        let mut out = Vec::new();
        Self::read(&self.rotated(), q, &mut out)?;
        Self::read(&self.path, q, &mut out)?;
        let mut out: Vec<AuditEvent> = last_of_each(out).into_iter().filter(|e| q.matches(e)).collect();
        newest_first(&mut out, q.limit);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(time: i64, actor: &str, action: &str) -> AuditEvent {
        AuditEvent {
            id: String::new(),
            time,
            actor: actor.into(),
            action: action.into(),
            target: String::new(),
            outcome: Outcome::Ok,
            detail: String::new(),
            source: String::new(),
            signature: None,
        }
    }

    fn all() -> AuditQuery {
        AuditQuery { from: 0, to: i64::MAX, limit: 100, actor: None, action: None, outcome: None }
    }

    #[tokio::test]
    async fn file_store_appends_rotates_and_filters() {
        let dir = tempfile::tempdir().unwrap();
        let s = FileAuditStore::new(dir.path().join("audit.jsonl"), 4096);
        for i in 0..100 {
            s.append(&ev(i, if i % 2 == 0 { "admin" } else { "user:bob" }, "user.create")).await.unwrap();
        }
        assert!(dir.path().join("audit.1.jsonl").exists(), "rotated");
        let got = s.query(&all()).await.unwrap();
        assert!(got.len() < 100 && got.len() > 20, "older events dropped at rotation: {}", got.len());
        assert_eq!(got[0].time, 99, "newest first");
        let q = AuditQuery { actor: Some("user:bob".into()), limit: 3, ..all() };
        let got = s.query(&q).await.unwrap();
        assert_eq!(got.iter().map(|e| e.time).collect::<Vec<_>>(), vec![99, 97, 95]);
        let q = AuditQuery { action: Some("apikey.".into()), ..all() };
        assert!(s.query(&q).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn memory_store_keeps_newest() {
        let s = MemoryAuditStore::new(3);
        for i in 0..5 {
            s.append(&ev(i, "admin", "auth.login")).await.unwrap();
        }
        let got = s.query(&all()).await.unwrap();
        assert_eq!(got.iter().map(|e| e.time).collect::<Vec<_>>(), vec![4, 3, 2]);
        assert_eq!(Outcome::from_status(403), Outcome::Denied);
        assert_eq!(Outcome::from_status(204), Outcome::Ok);
    }

    #[tokio::test]
    async fn pending_events_are_replaced_by_their_result() {
        let dir = tempfile::tempdir().unwrap();
        let file = FileAuditStore::new(dir.path().join("audit.jsonl"), 1 << 20);
        let mem = MemoryAuditStore::new(10);
        for s in [&file as &dyn AuditStore, &mem] {
            let mut e = ev(5, "admin", "user.create");
            e.id = "n1-1".into();
            e.outcome = Outcome::Pending;
            s.append(&e).await.unwrap();
            s.append(&ev(6, "admin", "group.create")).await.unwrap();
            assert_eq!(s.query(&all()).await.unwrap()[1].outcome, Outcome::Pending);
            e.outcome = Outcome::Ok;
            s.append(&e).await.unwrap();
            let got = s.query(&all()).await.unwrap();
            assert_eq!(got.len(), 2, "{got:?}");
            assert_eq!((got[1].action.as_str(), got[1].outcome), ("user.create", Outcome::Ok));
            let q = AuditQuery { outcome: Some(Outcome::Pending), ..all() };
            assert!(s.query(&q).await.unwrap().is_empty(), "the pending record is gone");
        }
        assert_eq!(Outcome::parse("pending"), Some(Outcome::Pending));
    }
}
