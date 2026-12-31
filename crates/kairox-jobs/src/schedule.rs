//! Scheduled jobs: an export, a configuration backup, a database snapshot
//! or packing into compressed blocks that runs again every N hours (for example a nightly
//! backup, or a daily export of the last day's data).
//!
//! Schedules are records `schedule/<id>` in the job table. The passphrase
//! of a backup schedule, or of an encrypted export schedule, has to be kept
//! for unattended runs: it is stored
//! with the security records (`schedule-secret/<id>`), next to the
//! password hashes, never in the job table and never returned by the API.
//! The scheduler checks every 30 seconds; runs missed while the node was
//! down are skipped, not caught up. In a cluster the records are shared, and
//! every node reads them again before it looks for due runs, so a schedule
//! made, paused or deleted on one node counts on all of them.
//!
//! A new installation gets one schedule by itself: packing finished hours into
//! compressed blocks every day ([`Jobs::compress_by_default`]).

use crate::backup::{BackupSpec, check_passphrase};
use crate::export::{Compression, ExportSpec, Format};
use crate::pack::PackSpec;
use crate::snapshot::SnapshotSpec;
use crate::{JobSpec, Jobs, Status, SubmitError, hex, now_ms, random_bytes};
use kairox_core::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

pub(crate) const PREFIX: &str = "schedule/";
pub(crate) const SECRET_PREFIX: &str = "schedule-secret/";
const HOUR: i64 = 3_600_000;
/// Set once it was decided whether this installation gets the daily
/// compression by itself, so deleting that schedule is final.
const DEFAULTS_KEY: &str = "defaults/daily-compression";
/// The same on every node, so nodes that start together make one schedule.
const DAILY_COMPRESSION_ID: &str = "daily-compression";

/// What a schedule starts each time.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ScheduledJob {
    /// Export the `lookback_hours` before each run.
    Export {
        #[serde(default)]
        metrics: Vec<String>,
        /// Streams of events, or `*` patterns.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        events: Vec<String>,
        #[serde(default)]
        tags: BTreeMap<String, Vec<String>>,
        lookback_hours: u32,
        #[serde(default)]
        format: Format,
        #[serde(default)]
        compression: Compression,
        /// Encrypt each export; stored with the security records, never returned.
        #[serde(default, skip_serializing)]
        passphrase: String,
        /// Set when a passphrase was given.
        #[serde(default)]
        encrypted: bool,
    },
    ConfigBackup {
        /// Stored with the security records; never returned.
        #[serde(default, skip_serializing)]
        passphrase: String,
        #[serde(default = "yes")]
        include_config: bool,
    },
    /// Pack hours older than `min_age_hours` into compressed blocks.
    PackBlocks {
        #[serde(default = "day")]
        min_age_hours: u32,
    },
    /// A database snapshot, kept `keep_days` (0: until deleted).
    DbSnapshot {
        #[serde(default = "thirty")]
        keep_days: u32,
    },
}

fn thirty() -> u32 {
    30
}

fn day() -> u32 {
    24
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Schedule {
    pub id: String,
    pub name: String,
    pub job: ScheduledJob,
    /// Hours between runs (1 to 8760).
    pub every_hours: u32,
    /// Next run, milliseconds since the epoch.
    pub next_run: i64,
    /// False while paused: it stays in the list but does not run.
    #[serde(default = "yes")]
    pub enabled: bool,
    pub owner: String,
    pub created: i64,
    pub last_run: Option<i64>,
    /// The job started by the last run.
    pub last_job: Option<String>,
    pub last_error: Option<String>,
}

/// A request to create a schedule.
#[derive(Debug, Clone, Deserialize)]
pub struct NewSchedule {
    pub name: String,
    pub job: ScheduledJob,
    pub every_hours: u32,
    /// First run; default one interval from now.
    pub first_run: Option<i64>,
}

/// The daily compression of stored history, as the Overview shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DailyCompression {
    /// A schedule packs new history at least once a day.
    pub on: bool,
    /// It is on, but its last run failed.
    pub failed: bool,
}

impl ScheduledJob {
    pub fn kind(&self) -> &'static str {
        match self {
            ScheduledJob::Export { .. } => "export",
            ScheduledJob::ConfigBackup { .. } => "config_backup",
            ScheduledJob::PackBlocks { .. } => "pack_blocks",
            ScheduledJob::DbSnapshot { .. } => "db_snapshot",
        }
    }

    /// Runs need the passphrase kept with the security records.
    fn needs_secret(&self) -> bool {
        match self {
            ScheduledJob::Export { encrypted, .. } => *encrypted,
            ScheduledJob::ConfigBackup { .. } => true,
            ScheduledJob::PackBlocks { .. } | ScheduledJob::DbSnapshot { .. } => false,
        }
    }

    /// The job for a run at `now`.
    fn job_at(&self, now: i64, passphrase: Option<String>) -> JobSpec {
        match self {
            ScheduledJob::Export { metrics, events, tags, lookback_hours, format, compression, encrypted, .. } => {
                JobSpec::Export(ExportSpec {
                    metrics: metrics.clone(),
                    events: events.clone(),
                    tags: tags.clone(),
                    start: (now - *lookback_hours as i64 * HOUR).max(0),
                    end: Some(now),
                    format: *format,
                    compression: *compression,
                    passphrase: passphrase.unwrap_or_default(),
                    encrypted: *encrypted,
                })
            }
            ScheduledJob::ConfigBackup { include_config, .. } => JobSpec::ConfigBackup(BackupSpec {
                passphrase: passphrase.unwrap_or_default(),
                include_config: *include_config,
            }),
            ScheduledJob::PackBlocks { min_age_hours } => {
                JobSpec::PackBlocks(PackSpec { min_age_hours: *min_age_hours, ..Default::default() })
            }
            ScheduledJob::DbSnapshot { keep_days } => {
                JobSpec::DbSnapshot(SnapshotSpec { keep_days: *keep_days, uploaded: None })
            }
        }
    }
}

impl Jobs {
    /// Every schedule, by name.
    pub fn schedules(&self) -> Vec<Schedule> {
        let mut v: Vec<Schedule> =
            self.inner.schedules.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
        v.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        v
    }

    pub fn schedule(&self, id: &str) -> Option<Schedule> {
        self.inner.schedules.lock().unwrap_or_else(|e| e.into_inner()).get(id).cloned()
    }

    pub async fn create_schedule(&self, mut s: NewSchedule, owner: &str) -> std::result::Result<Schedule, SubmitError> {
        let bad = |m: &str| Err(SubmitError::Invalid(m.to_string()));
        s.name = s.name.trim().to_string();
        if s.name.is_empty() || s.name.chars().count() > 100 {
            return bad("give the schedule a name of at most 100 characters");
        }
        if !(1..=8760).contains(&s.every_hours) {
            return bad("every_hours must be between 1 and 8760");
        }
        let now = now_ms();
        let mut secret = None;
        match &mut s.job {
            ScheduledJob::Export {
                metrics,
                events,
                lookback_hours,
                format,
                compression,
                tags,
                passphrase,
                encrypted,
            } => {
                if !(1..=87_600).contains(lookback_hours) {
                    return bad("lookback_hours must be between 1 and 87600");
                }
                // Validate the way a one-off export would be.
                let mut probe = ExportSpec {
                    metrics: metrics.clone(),
                    events: events.clone(),
                    tags: tags.clone(),
                    start: 0,
                    end: Some(now),
                    format: *format,
                    compression: *compression,
                    passphrase: passphrase.clone(),
                    encrypted: *encrypted,
                };
                probe.validate().map_err(SubmitError::Invalid)?;
                *metrics = probe.metrics;
                *events = probe.events;
                *compression = probe.compression;
                *encrypted = probe.encrypted;
                if *encrypted {
                    secret = Some(std::mem::take(passphrase));
                }
            }
            ScheduledJob::ConfigBackup { passphrase, .. } => {
                check_passphrase(passphrase).map_err(SubmitError::Invalid)?;
                secret = Some(std::mem::take(passphrase));
            }
            ScheduledJob::PackBlocks { min_age_hours } => {
                PackSpec { min_age_hours: *min_age_hours, ..Default::default() }
                    .validate()
                    .map_err(SubmitError::Invalid)?;
            }
            ScheduledJob::DbSnapshot { keep_days } => {
                if *keep_days > 3650 {
                    return bad("keep_days must be 3650 or less (0 keeps every snapshot)");
                }
            }
        }
        let first = s.first_run.unwrap_or(now + s.every_hours as i64 * HOUR);
        let sched = Schedule {
            id: hex(&random_bytes::<8>()),
            name: s.name,
            job: s.job,
            every_hours: s.every_hours,
            next_run: first.max(now),
            enabled: true,
            owner: owner.to_string(),
            created: now,
            last_run: None,
            last_job: None,
            last_error: None,
        };
        if let Some(p) = secret {
            self.inner.security_records.put(&format!("{SECRET_PREFIX}{}", sched.id), &p).await?;
        }
        let _one = self.inner.schedule_lock.lock().await;
        self.save_schedule(&sched).await?;
        self.inner.schedules.lock().unwrap_or_else(|e| e.into_inner()).insert(sched.id.clone(), sched.clone());
        Ok(sched)
    }

    pub async fn delete_schedule(&self, id: &str) -> Result<bool> {
        let _one = self.inner.schedule_lock.lock().await;
        let removed = self.inner.schedules.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
        let Some(s) = removed else { return Ok(false) };
        self.inner.records.delete(&format!("{PREFIX}{id}")).await?;
        if s.job.needs_secret() {
            self.inner.security_records.delete(&format!("{SECRET_PREFIX}{id}")).await?;
        }
        Ok(true)
    }

    /// Pause or resume a schedule; `None` when there is no such schedule.
    /// Runs missed while it was paused are skipped.
    pub async fn set_schedule_enabled(&self, id: &str, enabled: bool) -> Result<Option<Schedule>> {
        let _one = self.inner.schedule_lock.lock().await;
        let Some(mut s) = self.stored_schedule(id).await? else { return Ok(None) };
        if enabled && !s.enabled {
            s.skip_missed(now_ms());
        }
        s.enabled = enabled;
        self.save_schedule(&s).await?;
        self.inner.schedules.lock().unwrap_or_else(|e| e.into_inner()).insert(s.id.clone(), s.clone());
        Ok(Some(s))
    }

    /// The saved record of a schedule: another node may have changed it.
    async fn stored_schedule(&self, id: &str) -> Result<Option<Schedule>> {
        let key = format!("{PREFIX}{id}");
        let found = self.inner.records.list().await?.into_iter().find(|(k, _)| *k == key);
        Ok(found.and_then(|(_, v)| parse(&v)))
    }

    /// Take over what `records` say about schedules. Call with
    /// `schedule_lock` held since before the records were read.
    pub(crate) fn refresh_schedules(&self, records: &[(String, String)]) {
        let mut all = self.inner.schedules.lock().unwrap_or_else(|e| e.into_inner());
        let mut now = BTreeMap::new();
        for mut s in records.iter().filter(|(k, _)| k.starts_with(PREFIX)).filter_map(|(_, v)| parse(v)) {
            // A run that could not be saved must not start again.
            if let Some(mine) = all.get(&s.id)
                && mine.last_run > s.last_run
            {
                s.next_run = s.next_run.max(mine.next_run);
                s.last_run = mine.last_run;
                s.last_job = mine.last_job.clone();
                s.last_error = mine.last_error.clone();
            }
            now.insert(s.id.clone(), s);
        }
        *all = now;
    }

    /// Give a new installation a daily run that packs finished hours into
    /// compressed blocks. Decided once: an installation that already has
    /// metrics or jobs keeps its schedules as they are, and a deleted
    /// schedule does not come back. Tried again later when storage is down.
    /// Call before the server takes writes.
    pub async fn compress_by_default(&self) {
        self.inner.defaults_pending.store(true, Ordering::Relaxed);
        self.decide_defaults().await;
    }

    pub(crate) async fn decide_defaults(&self) {
        if !self.inner.defaults_pending.load(Ordering::Relaxed) || self.inner.packer.get().is_none() {
            return;
        }
        match self.try_defaults().await {
            Ok(()) => self.inner.defaults_pending.store(false, Ordering::Relaxed),
            Err(e) => tracing::debug!(error = %e, "daily compression not yet decided"),
        }
    }

    async fn try_defaults(&self) -> Result<()> {
        let _one = self.inner.schedule_lock.lock().await;
        let records = self.inner.records.list().await?;
        if records.iter().any(|(k, _)| k == DEFAULTS_KEY) {
            return Ok(());
        }
        let new =
            records.is_empty() && self.inner.store.metric_names().await?.iter().all(|m| m.starts_with("_kairox."));
        if new {
            let now = now_ms();
            let s = Schedule {
                id: DAILY_COMPRESSION_ID.into(),
                name: "Daily history compression".into(),
                job: ScheduledJob::PackBlocks { min_age_hours: day() },
                every_hours: 24,
                next_run: now + 24 * HOUR,
                enabled: true,
                owner: "system".into(),
                created: now,
                last_run: None,
                last_job: None,
                last_error: None,
            };
            self.save_schedule(&s).await?;
            self.inner.schedules.lock().unwrap_or_else(|e| e.into_inner()).insert(s.id.clone(), s);
            tracing::info!("new installation: stored history is compressed once a day (Jobs > Compress history)");
        }
        self.inner.records.put(DEFAULTS_KEY, if new { "on" } else { "unchanged" }).await
    }

    /// Whether stored history is compressed every day; `None` when the
    /// storage backend has no compressed blocks.
    pub fn daily_compression(&self) -> Option<DailyCompression> {
        self.inner.packer.get()?;
        // Alone, this node has to run schedules itself; in a cluster another one may.
        let runs = self.inner.cfg.run_schedules || self.inner.node.get().is_some();
        let daily: Vec<Schedule> = self
            .schedules()
            .into_iter()
            .filter(|s| runs && s.enabled && s.every_hours <= 24 && matches!(s.job, ScheduledJob::PackBlocks { .. }))
            .collect();
        let failed = |s: &Schedule| {
            s.last_error.is_some()
                || s.last_job.as_ref().and_then(|j| self.get(j)).is_some_and(|j| j.status == Status::Failed)
        };
        Some(DailyCompression { on: !daily.is_empty(), failed: !daily.is_empty() && daily.iter().all(failed) })
    }

    async fn save_schedule(&self, s: &Schedule) -> Result<()> {
        let json = serde_json::to_string(s).expect("schedule serializes");
        self.inner.records.put(&format!("{PREFIX}{}", s.id), &json).await
    }

    /// Start a schedule's job now (the "run now" button, and the scheduler).
    pub async fn run_schedule(&self, id: &str) -> std::result::Result<crate::Job, SubmitError> {
        let Some(mut s) = self.schedule(id) else {
            return Err(SubmitError::Invalid(format!("no such schedule: {id}")));
        };
        let now = now_ms();
        let pass = match s.job.needs_secret() {
            true => self
                .inner
                .security_records
                .list()
                .await?
                .into_iter()
                .find(|(k, _)| *k == format!("{SECRET_PREFIX}{id}"))
                .map(|(_, v)| v),
            false => None,
        };
        let result = self.submit(s.job.job_at(now, pass), &s.owner).await;
        s.last_run = Some(now);
        match &result {
            Ok(j) => {
                s.last_job = Some(j.id.clone());
                s.last_error = None;
            }
            Err(e) => s.last_error = Some(e.to_string()),
        }
        let _one = self.inner.schedule_lock.lock().await;
        if let Some(cur) = self.inner.schedules.lock().unwrap_or_else(|e| e.into_inner()).get_mut(id) {
            cur.last_run = s.last_run;
            cur.last_job = s.last_job.clone();
            cur.last_error = s.last_error.clone();
            s.next_run = cur.next_run;
        }
        // Another node may have paused or deleted it meanwhile.
        if let Ok(Some(stored)) = self.stored_schedule(id).await {
            s.enabled = stored.enabled;
            s.next_run = s.next_run.max(stored.next_run);
            let _ = self.save_schedule(&s).await;
        }
        result
    }

    /// Start every schedule due at `now`; move each to its next run after `now`.
    pub async fn run_due(&self, now: i64) {
        let due: Vec<String> = {
            let mut all = self.inner.schedules.lock().unwrap_or_else(|e| e.into_inner());
            let mut due = Vec::new();
            for s in all.values_mut() {
                if s.enabled && s.next_run <= now {
                    s.skip_missed(now);
                    due.push(s.id.clone());
                }
            }
            due
        };
        for id in due {
            match self.run_schedule(&id).await {
                Ok(j) => tracing::info!(schedule = id, job = j.id, "scheduled job started"),
                Err(e) => tracing::warn!(schedule = id, error = %e, "scheduled job could not start"),
            }
        }
    }

    pub(crate) fn load_schedule(&self, json: &str) {
        if let Some(s) = parse(json) {
            self.inner.schedules.lock().unwrap_or_else(|e| e.into_inner()).insert(s.id.clone(), s);
        }
    }
}

impl Schedule {
    /// Move the next run past `now`, skipping runs missed while the node
    /// was down or the schedule paused.
    fn skip_missed(&mut self, now: i64) {
        if self.next_run <= now {
            let step = self.every_hours as i64 * HOUR;
            self.next_run += ((now - self.next_run) / step + 1) * step;
        }
    }
}

fn parse(json: &str) -> Option<Schedule> {
    serde_json::from_str(json).inspect_err(|e| tracing::warn!(error = %e, "skipping unreadable schedule record")).ok()
}
