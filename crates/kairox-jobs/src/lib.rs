//! Background jobs (ADR 0011).
//!
//! A job is started over the API (the UI's Jobs page), runs on this node at
//! low priority, reports progress, can be cancelled, and leaves files that
//! can be downloaded until they expire. Kinds:
//!
//! - [`export`]: chosen metrics and a time range to JSON lines (KairosDB's
//!   own export format), CSV or Parquet, with a manifest of checksums.
//! - [`import`]: the same files, or a KairosDB write body, back in through
//!   the normal write path. A dry run only validates.
//! - [`backup`]: the security records and the config file in one
//!   passphrase-encrypted file; [`backup::restore`] reads it back.
//! - [`pack`]: pack closed hours of stored points into compressed blocks.
//! - [`snapshot`]: a copy of every data table in one file, and restoring it.
//!
//! Exports can be encrypted with a passphrase ([`crypt`]); imports detect
//! encrypted files and decrypt them.
//!
//! Job records are small JSON documents in a [`SecretStore`]-shaped table
//! (Cassandra `<keyspace>.jobs`, or a file for the memory backend), so they
//! survive restarts. Files are written under [`JobsConfig::dir`] and, when
//! [`JobsConfig::storage`] is set, moved to object storage (S3, Azure Blob,
//! GCS or a mounted directory, see [`storage`]) when the job finishes. A
//! job that was running when the node stopped starts again from the
//! beginning (exports and imports overwrite, so a rerun gives the same
//! result); one that needs a passphrase fails instead, since passphrases
//! are never stored.

pub mod backup;
pub mod compress;
pub mod crypt;
pub mod events;
pub mod export;
pub mod import;
pub mod kairosdb;
pub mod pack;
pub mod schedule;
pub mod snapshot;
pub mod storage;

use kairox_auth::SecretStore;
use kairox_core::{Error, Result};
use kairox_storage::Storage;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Semaphore;

const RECORD_PREFIX: &str = "job/";

/// Where and how jobs run.
#[derive(Debug, Clone)]
pub struct JobsConfig {
    /// Job files (exports, uploads, backups), one directory per job.
    pub dir: PathBuf,
    /// Jobs running at once; the rest wait in the queue.
    pub max_concurrent: usize,
    /// Points per second each job may read or write, so jobs never crowd
    /// out ingestion and queries. 0 = no limit.
    pub points_per_sec: u64,
    /// How long finished jobs and their files are kept.
    pub retention: Duration,
    /// Start scheduled jobs on this node. With several nodes, enable it on
    /// one only until the cluster has a leader.
    pub run_schedules: bool,
    /// Keep finished job files in object storage instead of `dir`.
    pub storage: Option<storage::StorageConfig>,
    /// Largest database snapshot file that may be uploaded, in bytes.
    pub snapshot_upload_max: u64,
}

impl JobsConfig {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        JobsConfig {
            dir: dir.into(),
            max_concurrent: 1,
            points_per_sec: 500_000,
            retention: Duration::from_secs(7 * 24 * 3600),
            run_schedules: true,
            storage: None,
            snapshot_upload_max: 50 << 30,
        }
    }
}

/// What a job does. Serialized with a `type` field.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum JobSpec {
    Export(export::ExportSpec),
    Import(import::ImportSpec),
    ImportKairosdb(kairosdb::KairosDbImportSpec),
    ConfigBackup(backup::BackupSpec),
    /// Apply a compression rule to stored data.
    Compress(compress::CompressSpec),
    /// Pack closed hours into compressed blocks (Cassandra).
    PackBlocks(pack::PackSpec),
    /// Copy every data table into one file (Cassandra).
    DbSnapshot(snapshot::SnapshotSpec),
    /// Write a snapshot back.
    DbRestore(snapshot::RestoreSpec),
}

impl JobSpec {
    /// The job runs with a passphrase that is never stored.
    pub fn needs_secret(&self) -> bool {
        match self {
            JobSpec::ConfigBackup(_) => true,
            JobSpec::Export(e) => e.encrypted,
            JobSpec::Import(i) => i.encrypted,
            JobSpec::ImportKairosdb(_)
            | JobSpec::Compress(_)
            | JobSpec::PackBlocks(_)
            | JobSpec::DbSnapshot(_)
            | JobSpec::DbRestore(_) => false,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            JobSpec::Export(_) => "export",
            JobSpec::Import(_) => "import",
            JobSpec::ImportKairosdb(_) => "import_kairosdb",
            JobSpec::ConfigBackup(_) => "config_backup",
            JobSpec::Compress(_) => "compress",
            JobSpec::PackBlocks(_) => "pack_blocks",
            JobSpec::DbSnapshot(_) => "db_snapshot",
            JobSpec::DbRestore(_) => "db_restore",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl Status {
    pub fn finished(self) -> bool {
        matches!(self, Status::Succeeded | Status::Failed | Status::Cancelled)
    }
}

/// Work done so far. `total` is 0 until known.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    /// Points read (export) or written (import).
    pub points: u64,
}

/// A file a job produced, downloadable until the job expires.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobFile {
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub spec: JobSpec,
    pub status: Status,
    /// Who started it: `admin`, `user:<name>`, `api_key:<id>` or `anonymous`.
    pub owner: String,
    /// Milliseconds since the epoch.
    pub created: i64,
    pub started: Option<i64>,
    pub finished: Option<i64>,
    /// When the job and its files are deleted.
    pub expires: Option<i64>,
    #[serde(default)]
    pub progress: Progress,
    #[serde(default)]
    pub files: Vec<JobFile>,
    /// Where the files are kept when not on this node's disk: the object
    /// storage location (`s3://bucket/folder`, ...). They are under
    /// `<location>/<job id>/`.
    #[serde(default)]
    pub location: Option<String>,
    pub error: Option<String>,
    /// The cluster node that ran the job; without job storage its files
    /// are on that node's disk only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    /// Kind-specific result, e.g. the points per metric of an export.
    pub summary: Option<serde_json::Value>,
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub(crate) fn random_bytes<const N: usize>() -> [u8; N] {
    use argon2::password_hash::rand_core::{OsRng, RngCore};
    let mut b = [0u8; N];
    OsRng.fill_bytes(&mut b);
    b
}

/// `2 * n` random hex digits.
pub fn random_hex(n: usize) -> String {
    use argon2::password_hash::rand_core::{OsRng, RngCore};
    let mut b = vec![0u8; n];
    OsRng.fill_bytes(&mut b);
    hex(&b)
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Size and SHA-256 of a finished file.
pub(crate) fn describe(path: &Path) -> Result<JobFile> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    let mut bytes = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        h.update(&buf[..n]);
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
    Ok(JobFile { name, bytes, sha256: hex(&h.finalize()) })
}

/// A file name a job may serve: no path separators, no leading dot.
pub fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Handed to a running job: progress, cancellation and the rate limit.
pub struct Ctx {
    pub(crate) jobs: Arc<Inner>,
    pub(crate) id: String,
    dir: PathBuf,
    cancel: Arc<AtomicBool>,
    started: Instant,
    last_save: Mutex<Instant>,
}

impl Ctx {
    /// The job's own directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn store(&self) -> &Arc<dyn Storage> {
        &self.jobs.store
    }

    /// Take out the values a type lock refuses.
    pub(crate) async fn sift(&self, batches: &mut Vec<kairox_core::WriteBatch>) -> kairox_storage::type_locks::Refused {
        let Some(l) = self.jobs.type_locks.get() else { return Default::default() };
        l.learn(batches.iter().map(|b| b.name.as_str())).await;
        l.sift(batches)
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// `Err` when the job was cancelled; call between units of work.
    pub fn check(&self) -> Result<()> {
        if self.cancelled() { Err(Error::Storage("cancelled".into())) } else { Ok(()) }
    }

    /// Record progress; saved to the job table at most every 2 seconds.
    pub async fn progress(&self, p: Progress) {
        self.jobs.update(&self.id, |j| j.progress = p.clone());
        let due = {
            let mut last = self.last_save.lock().unwrap_or_else(|e| e.into_inner());
            if last.elapsed() >= Duration::from_secs(2) {
                *last = Instant::now();
                true
            } else {
                false
            }
        };
        if due {
            self.jobs.save(&self.id).await;
        }
    }

    /// Sleep as needed so `points` so far stays under the rate limit.
    pub async fn pace(&self, points: u64) {
        let rate = self.jobs.cfg.points_per_sec;
        if rate == 0 {
            return;
        }
        let due = Duration::from_secs_f64(points as f64 / rate as f64);
        let elapsed = self.started.elapsed();
        if due > elapsed {
            tokio::time::sleep(due - elapsed).await;
        }
    }

    pub(crate) fn config_text(&self) -> Option<&str> {
        self.jobs.config_text.as_deref()
    }

    pub(crate) fn security_records(&self) -> &Arc<dyn SecretStore> {
        &self.jobs.security_records
    }
}

/// Why a job was not accepted.
#[derive(Debug)]
pub enum SubmitError {
    /// The request is wrong; the message says why.
    Invalid(String),
    Storage(Error),
}

impl std::fmt::Display for SubmitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SubmitError::Invalid(m) => f.write_str(m),
            SubmitError::Storage(e) => e.fmt(f),
        }
    }
}

impl From<Error> for SubmitError {
    fn from(e: Error) -> Self {
        SubmitError::Storage(e)
    }
}

/// A job file to send: a local path, or a stream from object storage.
/// Reads a job file from another cluster node's local job storage
/// (implemented over the cluster's gRPC API by the server).
#[async_trait::async_trait]
pub trait PeerFiles: Send + Sync {
    /// File `name` of job `id`, held by node `node`: its size and bytes.
    /// The error names the node and says why (down, file gone).
    async fn read(
        &self,
        node: &str,
        id: &str,
        name: &str,
    ) -> std::result::Result<(u64, futures::stream::BoxStream<'static, std::io::Result<bytes::Bytes>>), String>;
}

pub enum FileBody {
    Local(PathBuf),
    Remote { size: u64, stream: futures::stream::BoxStream<'static, std::io::Result<bytes::Bytes>> },
}

/// What a job returns when it succeeds.
pub struct Outcome {
    pub files: Vec<JobFile>,
    pub summary: serde_json::Value,
}

pub(crate) struct Inner {
    store: Arc<dyn Storage>,
    /// Where job records are kept.
    records: Arc<dyn SecretStore>,
    /// The security records a configuration backup saves.
    security_records: Arc<dyn SecretStore>,
    config_text: Option<String>,
    cfg: JobsConfig,
    jobs: Mutex<BTreeMap<String, Job>>,
    cancel: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// The events add-on, when this server knows one.
    events: std::sync::OnceLock<Arc<dyn events::EventFiles>>,
    /// Secrets of queued jobs (backup and export passphrases), never written to disk.
    secrets: Mutex<HashMap<String, String>>,
    /// Object storage for finished job files, when configured.
    remote: Option<storage::ObjectStorage>,
    schedules: Mutex<BTreeMap<String, schedule::Schedule>>,
    /// Held while schedule records are read or written together with `schedules`.
    schedule_lock: tokio::sync::Mutex<()>,
    /// The default schedules of a new installation are not decided yet.
    defaults_pending: AtomicBool,
    slots: Semaphore,
    /// Reads KairosDB keyspaces; set when the backend is Cassandra.
    kairosdb: std::sync::OnceLock<Arc<dyn kairosdb::KairosDbConnect>>,
    /// Packs points into compressed blocks; set when the backend is Cassandra.
    packer: std::sync::OnceLock<Arc<dyn kairox_storage::BlockPacking>>,
    type_locks: std::sync::OnceLock<Arc<kairox_storage::type_locks::TypeLocks>>,
    /// Saves and restores the database; set when the backend is Cassandra.
    snapshots: std::sync::OnceLock<Arc<dyn kairox_storage::Snapshots>>,
    /// In a cluster: true while this node is the leader that runs schedules.
    leader: std::sync::OnceLock<Box<dyn Fn() -> bool + Send + Sync>>,
    /// This node's cluster id, recorded on the jobs it runs.
    node: std::sync::OnceLock<String>,
    /// Reaches files on other nodes' disks.
    peers: std::sync::OnceLock<Arc<dyn PeerFiles>>,
}

impl Inner {
    fn update(&self, id: &str, f: impl FnOnce(&mut Job)) -> Option<Job> {
        let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        let j = jobs.get_mut(id)?;
        f(j);
        Some(j.clone())
    }

    pub(crate) fn get(&self, id: &str) -> Option<Job> {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).get(id).cloned()
    }

    async fn save(&self, id: &str) {
        let Some(job) = self.get(id) else { return };
        let json = serde_json::to_string(&job).expect("job serializes");
        if let Err(e) = self.records.put(&format!("{RECORD_PREFIX}{id}"), &json).await {
            tracing::warn!(job = id, error = %e, "saving job record failed");
        }
    }
}

/// The jobs of one node.
#[derive(Clone)]
pub struct Jobs {
    inner: Arc<Inner>,
}

impl Jobs {
    /// Load job records, restart interrupted jobs and start the expiry
    /// sweep. `records` keeps job records; `security_records` are the
    /// records a configuration backup saves and a restore writes;
    /// `config_text` is the config file included in backups.
    pub async fn open(
        store: Arc<dyn Storage>,
        records: Arc<dyn SecretStore>,
        security_records: Arc<dyn SecretStore>,
        config_text: Option<String>,
        cfg: JobsConfig,
    ) -> Result<Jobs> {
        std::fs::create_dir_all(&cfg.dir)?;
        let remote = match cfg.storage.as_ref().filter(|s| !s.location.trim().is_empty()) {
            Some(s) => Some(storage::ObjectStorage::open(s).map_err(|m| Error::Storage(format!("job storage: {m}")))?),
            None => None,
        };
        if let Some(r) = &remote {
            tracing::info!(location = r.location(), "job files are kept in object storage");
        }
        let jobs = Jobs {
            inner: Arc::new(Inner {
                store,
                records,
                security_records,
                config_text,
                slots: Semaphore::new(cfg.max_concurrent.max(1)),
                cfg,
                jobs: Mutex::default(),
                cancel: Mutex::default(),
                secrets: Mutex::default(),
                remote,
                schedules: Mutex::default(),
                schedule_lock: Default::default(),
                defaults_pending: Default::default(),
                kairosdb: Default::default(),
                packer: Default::default(),
                type_locks: Default::default(),
                events: Default::default(),
                snapshots: Default::default(),
                leader: Default::default(),
                node: Default::default(),
                peers: Default::default(),
            }),
        };
        let mut restart = Vec::new();
        let loaded = match jobs.inner.records.list().await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e, "could not read job records; starting with none");
                Vec::new()
            }
        };
        for (k, v) in loaded {
            if k.starts_with(schedule::PREFIX) {
                jobs.load_schedule(&v);
                continue;
            }
            if !k.starts_with(RECORD_PREFIX) {
                continue;
            }
            let Ok(mut job) = serde_json::from_str::<Job>(&v) else {
                tracing::warn!(key = k, "skipping unreadable job record");
                continue;
            };
            if !job.status.finished() {
                if matches!(job.spec, JobSpec::DbRestore(_)) {
                    // Never repeated unattended: a replace would wipe what was written since.
                    job.status = Status::Failed;
                    job.error = Some("the node restarted during the restore; check the data and start it again".into());
                    job.finished = Some(now_ms());
                    job.expires = Some(now_ms() + jobs.inner.cfg.retention.as_millis() as i64);
                } else if job.spec.needs_secret() {
                    job.status = Status::Failed;
                    job.error = Some(format!(
                        "the node restarted before the {} finished; passphrases are not stored, so start it again",
                        job.spec.kind().replace('_', " ")
                    ));
                    job.finished = Some(now_ms());
                    job.expires = Some(now_ms() + jobs.inner.cfg.retention.as_millis() as i64);
                } else {
                    job.status = Status::Queued;
                    job.progress = Progress::default();
                    restart.push(job.id.clone());
                }
            }
            let id = job.id.clone();
            jobs.inner.jobs.lock().unwrap_or_else(|e| e.into_inner()).insert(id.clone(), job);
            if !restart.contains(&id) {
                jobs.inner.save(&id).await;
            }
        }
        for id in restart {
            tracing::info!(job = id, "restarting a job interrupted by a restart");
            jobs.spawn(id);
        }
        let weak = Arc::downgrade(&jobs.inner);
        tokio::spawn(async move {
            let mut ticks = 0u64;
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                let Some(inner) = weak.upgrade() else { break };
                let jobs = Jobs { inner };
                jobs.decide_defaults().await;
                // First: another node may have changed a schedule.
                jobs.refresh().await;
                if jobs.inner.cfg.run_schedules && jobs.inner.leader.get().is_none_or(|is_leader| is_leader()) {
                    jobs.run_due(now_ms()).await;
                }
                ticks += 1;
                if ticks.is_multiple_of(120) {
                    jobs.sweep().await;
                }
            }
        });
        Ok(jobs)
    }

    /// Enable `import_kairosdb` jobs.
    /// Run schedules only while `is_leader()` is true (the cluster's
    /// coordinator lease), so each scheduled job starts on one node.
    pub fn set_leader(&self, is_leader: impl Fn() -> bool + Send + Sync + 'static) {
        let _ = self.inner.leader.set(Box::new(is_leader));
    }

    /// This node's id in a cluster, recorded on the jobs it runs.
    pub fn set_node(&self, id: &str) {
        let _ = self.inner.node.set(id.to_string());
    }

    /// How to read files another node holds (in a cluster without job storage).
    pub fn set_peer_files(&self, p: Arc<dyn PeerFiles>) {
        let _ = self.inner.peers.set(p);
    }

    /// The node whose disk holds the files of `job`, when that is another
    /// node (no job storage): downloads and restores must happen there.
    pub fn held_elsewhere(&self, job: &Job) -> Option<String> {
        if job.location.is_some() {
            return None;
        }
        let holder = job.node.as_ref()?;
        (Some(holder) != self.inner.node.get()).then(|| holder.clone())
    }

    /// Pick up finished jobs other nodes ran (job records are shared in a
    /// cluster), and drop finished ones another node deleted, so every node
    /// lists the same finished jobs. Jobs running here are left alone.
    /// Schedules follow the shared records too.
    pub async fn refresh(&self) {
        let records = {
            let _one = self.inner.schedule_lock.lock().await;
            let Ok(records) = self.inner.records.list().await else { return };
            self.refresh_schedules(&records);
            records
        };
        let mut seen = std::collections::HashSet::new();
        let mut found = Vec::new();
        for (k, v) in records {
            let Some(id) = k.strip_prefix(RECORD_PREFIX) else { continue };
            seen.insert(id.to_string());
            if let Ok(job) = serde_json::from_str::<Job>(&v)
                && job.status.finished()
            {
                found.push(job);
            }
        }
        let running = self.inner.cancel.lock().unwrap_or_else(|e| e.into_inner()).keys().cloned().collect::<Vec<_>>();
        let mut jobs = self.inner.jobs.lock().unwrap_or_else(|e| e.into_inner());
        for job in found {
            if running.contains(&job.id) {
                continue;
            }
            jobs.insert(job.id.clone(), job);
        }
        // Another node's finished job whose record is gone was deleted there.
        let me = self.inner.node.get();
        jobs.retain(|id, j| seen.contains(id) || !j.status.finished() || j.node.as_ref() == me);
    }

    pub fn set_kairosdb(&self, c: Arc<dyn kairosdb::KairosDbConnect>) {
        let _ = self.inner.kairosdb.set(c);
    }

    /// Refuse values of the wrong type in imports, too.
    pub fn set_type_locks(&self, l: Arc<kairox_storage::type_locks::TypeLocks>) {
        let _ = self.inner.type_locks.set(l);
    }

    /// Enable events in exports and imports.
    pub fn set_events(&self, e: Arc<dyn events::EventFiles>) {
        let _ = self.inner.events.set(e);
    }

    /// Enable `pack_blocks` jobs.
    pub fn set_packer(&self, p: Arc<dyn kairox_storage::BlockPacking>) {
        let _ = self.inner.packer.set(p);
    }

    /// Enable `db_snapshot` and `db_restore` jobs.
    pub fn set_snapshots(&self, s: Arc<dyn kairox_storage::Snapshots>) {
        let _ = self.inner.snapshots.set(s);
    }

    pub fn config(&self) -> &JobsConfig {
        &self.inner.cfg
    }

    /// The security records backups save and restores replace.
    pub fn security_records(&self) -> &Arc<dyn SecretStore> {
        &self.inner.security_records
    }

    /// A fresh job id and its directory (for uploads before [`Jobs::submit_with_id`]).
    pub fn new_id(&self) -> Result<(String, PathBuf)> {
        let id = hex(&random_bytes::<8>());
        let dir = self.inner.cfg.dir.join(&id);
        std::fs::create_dir_all(&dir)?;
        Ok((id, dir))
    }

    /// Validate and queue a job.
    pub async fn submit(&self, spec: JobSpec, owner: &str) -> std::result::Result<Job, SubmitError> {
        let (id, _) = self.new_id()?;
        self.submit_with_id(id, spec, owner).await
    }

    pub async fn submit_with_id(
        &self,
        id: String,
        mut spec: JobSpec,
        owner: &str,
    ) -> std::result::Result<Job, SubmitError> {
        if !safe_name(&id) {
            return Err(SubmitError::Invalid("bad job id".into()));
        }
        let mut secret = None;
        match &mut spec {
            JobSpec::Export(e) => {
                e.validate().map_err(SubmitError::Invalid)?;
                if !e.events.is_empty() && self.inner.events.get().is_none() {
                    return Err(SubmitError::Invalid(events::not_available().to_string()));
                }
                if e.encrypted {
                    secret = Some(std::mem::take(&mut e.passphrase));
                }
            }
            JobSpec::Import(i) => {
                secret = import::check(i, &self.inner.cfg.dir.join(&id), self.inner.remote.as_ref()).await?;
            }
            JobSpec::ImportKairosdb(k) => {
                k.validate().map_err(SubmitError::Invalid)?;
                if self.inner.kairosdb.get().is_none() {
                    return Err(SubmitError::Invalid(kairosdb::not_available().to_string()));
                }
            }
            JobSpec::Compress(c) => c.validate().map_err(SubmitError::Invalid)?,
            JobSpec::DbSnapshot(s) => {
                if s.keep_days > 3650 {
                    return Err(SubmitError::Invalid("keep_days must be 3650 or less (0 keeps it)".into()));
                }
                if s.uploaded.is_some() && !self.inner.cfg.dir.join(&id).join(snapshot::UPLOAD).is_file() {
                    return Err(SubmitError::Invalid(
                        "send the snapshot file to POST /api/v1/jobs/snapshots/upload".into(),
                    ));
                }
                if self.inner.snapshots.get().is_none() {
                    return Err(SubmitError::Invalid(snapshot::not_available().to_string()));
                }
            }
            JobSpec::DbRestore(r) => {
                if self.inner.snapshots.get().is_none() {
                    return Err(SubmitError::Invalid(snapshot::not_available().to_string()));
                }
                snapshot::check_restore(self, r)?;
            }
            JobSpec::PackBlocks(p) => {
                p.validate().map_err(SubmitError::Invalid)?;
                if self.inner.packer.get().is_none() {
                    return Err(SubmitError::Invalid(pack::not_available().to_string()));
                }
            }
            JobSpec::ConfigBackup(b) => {
                backup::check_passphrase(&b.passphrase).map_err(SubmitError::Invalid)?;
                secret = Some(std::mem::take(&mut b.passphrase));
            }
        }
        if let Some(p) = secret {
            self.inner.secrets.lock().unwrap_or_else(|e| e.into_inner()).insert(id.clone(), p);
        }
        let job = Job {
            id: id.clone(),
            spec,
            status: Status::Queued,
            owner: owner.to_string(),
            created: now_ms(),
            started: None,
            finished: None,
            expires: None,
            progress: Progress::default(),
            files: Vec::new(),
            location: None,
            error: None,
            node: self.inner.node.get().cloned(),
            summary: None,
        };
        self.inner.jobs.lock().unwrap_or_else(|e| e.into_inner()).insert(id.clone(), job.clone());
        self.inner.save(&id).await;
        self.spawn(id);
        Ok(job)
    }

    /// Every job, newest first.
    pub fn list(&self) -> Vec<Job> {
        let mut v: Vec<Job> = self.inner.jobs.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
        v.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| b.id.cmp(&a.id)));
        v
    }

    pub fn get(&self, id: &str) -> Option<Job> {
        self.inner.get(id)
    }

    /// Ask a queued or running job to stop. `false` if it already finished.
    pub fn cancel(&self, id: &str) -> bool {
        let Some(job) = self.inner.get(id) else { return false };
        if job.status.finished() {
            return false;
        }
        if let Some(c) = self.inner.cancel.lock().unwrap_or_else(|e| e.into_inner()).get(id) {
            c.store(true, Ordering::Relaxed);
        }
        true
    }

    /// Cancel if needed and remove the job with its files.
    pub async fn delete(&self, id: &str) -> Result<bool> {
        let Some(job) = self.inner.get(id) else { return Ok(false) };
        if let Some(loc) = &job.location {
            match &self.inner.remote {
                Some(r) if r.location() == loc => r.delete_job(id).await?,
                _ => tracing::warn!(
                    job = id,
                    location = loc,
                    "job storage has changed; the job's files there are not deleted"
                ),
            }
        }
        self.cancel(id);
        self.inner.jobs.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
        self.inner.records.delete(&format!("{RECORD_PREFIX}{id}")).await?;
        let dir = self.inner.cfg.dir.join(id);
        if dir.exists() {
            std::fs::remove_dir_all(dir)?;
        }
        Ok(true)
    }

    /// Object storage for job files, when configured.
    pub fn storage(&self) -> Option<&storage::ObjectStorage> {
        self.inner.remote.as_ref()
    }

    /// Check the configured job storage (write, read back and delete a
    /// test file); `None` when job files stay on local disk.
    pub async fn test_storage(&self) -> Option<storage::StorageTest> {
        let cfg = self.inner.cfg.storage.as_ref().filter(|s| !s.location.trim().is_empty())?;
        Some(storage::test_connection(cfg).await)
    }

    /// A finished job's file, on local disk, in object storage, or on the
    /// disk of the cluster node that ran the job (streamed from there).
    pub async fn open_file(&self, id: &str, name: &str) -> Result<Option<FileBody>> {
        let Some(job) = self.inner.get(id) else { return Ok(None) };
        if job.status != Status::Succeeded || !safe_name(name) || !job.files.iter().any(|f| f.name == name) {
            return Ok(None);
        }
        if job.location.is_none() {
            if let Some(p) = self.file(id, name) {
                return Ok(Some(FileBody::Local(p)));
            }
            return match (self.held_elsewhere(&job), self.inner.peers.get()) {
                (Some(node), Some(peers)) => {
                    let (size, stream) = peers.read(&node, id, name).await.map_err(Error::Unavailable)?;
                    Ok(Some(FileBody::Remote { size, stream }))
                }
                _ => Ok(None),
            };
        }
        match &self.inner.remote {
            Some(r) => {
                let (size, stream) = r.read(id, name).await?;
                Ok(Some(FileBody::Remote { size, stream }))
            }
            None => Err(Error::Storage(format!(
                "the file is in {}, but no job storage is configured",
                job.location.unwrap_or_default()
            ))),
        }
    }

    /// Path of a finished job's file on this node's disk, if it is there.
    pub fn file(&self, id: &str, name: &str) -> Option<PathBuf> {
        let job = self.inner.get(id)?;
        if job.status != Status::Succeeded || !safe_name(name) || !job.files.iter().any(|f| f.name == name) {
            return None;
        }
        let p = self.inner.cfg.dir.join(id).join(name);
        p.is_file().then_some(p)
    }

    /// Delete jobs past their expiry, and directories no job owns.
    pub async fn sweep(&self) {
        let now = now_ms();
        let expired: Vec<String> = self
            .list()
            .into_iter()
            .filter(|j| j.status.finished() && j.expires.is_some_and(|e| e <= now))
            .map(|j| j.id)
            .collect();
        for id in expired {
            if let Err(e) = self.delete(&id).await {
                tracing::warn!(job = id, error = %e, "deleting an expired job failed");
            }
        }
        if let Ok(entries) = std::fs::read_dir(&self.inner.cfg.dir) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                let old = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .map(|t| t.elapsed().unwrap_or_default() > Duration::from_secs(24 * 3600))
                    .unwrap_or(false);
                if old && self.inner.get(&name).is_none() {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
    }

    fn spawn(&self, id: String) {
        let cancel = Arc::new(AtomicBool::new(false));
        self.inner.cancel.lock().unwrap_or_else(|e| e.into_inner()).insert(id.clone(), cancel.clone());
        let inner = self.inner.clone();
        tokio::spawn(async move {
            let _slot = inner.slots.acquire().await.expect("semaphore open");
            let dir = inner.cfg.dir.join(&id);
            let Some(job) = inner.get(&id) else { return };
            let finish = |status: Status, error: Option<String>, outcome: Option<Outcome>| {
                let retention = inner.cfg.retention.as_millis() as i64;
                inner.update(&id, |j| {
                    j.status = status;
                    j.error = error;
                    j.finished = Some(now_ms());
                    j.expires = match &j.spec {
                        // Snapshots are kept for their own time, or until deleted.
                        JobSpec::DbSnapshot(s) if status == Status::Succeeded => {
                            (s.keep_days > 0).then(|| now_ms() + s.keep_days as i64 * 86_400_000)
                        }
                        _ => Some(now_ms() + retention),
                    };
                    if let Some(o) = outcome {
                        j.files = o.files;
                        j.summary = Some(o.summary);
                    }
                })
            };
            if cancel.load(Ordering::Relaxed) {
                finish(Status::Cancelled, None, None);
                inner.save(&id).await;
                return;
            }
            inner.update(&id, |j| {
                j.status = Status::Running;
                j.started = Some(now_ms());
            });
            inner.save(&id).await;
            tracing::info!(job = id, kind = job.spec.kind(), owner = job.owner, "job started");
            let _ = std::fs::create_dir_all(&dir);
            let ctx = Ctx {
                jobs: inner.clone(),
                id: id.clone(),
                dir,
                cancel: cancel.clone(),
                started: Instant::now(),
                last_save: Mutex::new(Instant::now()),
            };
            let secret = inner.secrets.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            let result = match &job.spec {
                JobSpec::Export(s) => export::run(&ctx, s, secret.as_deref()).await,
                JobSpec::Import(s) => import::run(&ctx, s, secret.as_deref()).await,
                JobSpec::ImportKairosdb(s) => match inner.kairosdb.get() {
                    Some(c) => kairosdb::run(&ctx, s, c.as_ref()).await,
                    None => Err(kairosdb::not_available()),
                },
                JobSpec::Compress(s) => compress::run(&ctx, s).await,
                JobSpec::DbSnapshot(s) if s.uploaded.is_some() => snapshot::run_upload(&ctx).await,
                JobSpec::DbSnapshot(_) => match inner.snapshots.get() {
                    Some(d) => snapshot::run_snapshot(&ctx, d.as_ref()).await,
                    None => Err(snapshot::not_available()),
                },
                JobSpec::DbRestore(s) => match inner.snapshots.get() {
                    Some(d) => snapshot::run_restore(&ctx, s, d.as_ref()).await,
                    None => Err(snapshot::not_available()),
                },
                JobSpec::PackBlocks(s) => match inner.packer.get() {
                    Some(p) => pack::run(&ctx, s, p.as_ref()).await,
                    None => Err(pack::not_available()),
                },
                JobSpec::ConfigBackup(_) => match secret {
                    Some(p) => backup::run(&ctx, &p).await,
                    None => Err(Error::Storage("the passphrase is gone; start the backup again".into())),
                },
            };
            // Move the files to object storage.
            let mut location = None;
            let result = match (result, &inner.remote) {
                (Ok(o), Some(r)) if !o.files.is_empty() && !cancel.load(Ordering::Relaxed) => {
                    let mut up = Ok(());
                    for f in &o.files {
                        up = r.upload(&id, &f.name, &ctx.dir.join(&f.name)).await;
                        if up.is_err() {
                            break;
                        }
                    }
                    match up {
                        Ok(()) => {
                            location = Some(r.location().to_string());
                            for f in &o.files {
                                let _ = std::fs::remove_file(ctx.dir.join(&f.name));
                            }
                            Ok(o)
                        }
                        Err(e) => {
                            let _ = r.delete_job(&id).await;
                            Err(e)
                        }
                    }
                }
                (r, _) => r,
            };
            let done = match result {
                _ if cancel.load(Ordering::Relaxed) => finish(Status::Cancelled, None, None),
                Ok(o) => {
                    inner.update(&id, |j| j.location = location);
                    finish(Status::Succeeded, None, Some(o))
                }
                Err(e) => finish(Status::Failed, Some(e.to_string()), None),
            };
            if let Some(j) = done {
                tracing::info!(job = id, status = ?j.status, error = ?j.error, "job finished");
                if j.status != Status::Succeeded {
                    // Keep nothing half-written.
                    let _ = std::fs::remove_dir_all(inner.cfg.dir.join(&id));
                }
            }
            inner.save(&id).await;
            inner.cancel.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        });
    }

    /// Wait until a job finishes (tests and tools).
    pub async fn wait(&self, id: &str, timeout: Duration) -> Option<Job> {
        let end = Instant::now() + timeout;
        loop {
            let j = self.get(id)?;
            if j.status.finished() || Instant::now() >= end {
                return Some(j);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[cfg(test)]
mod tests;
