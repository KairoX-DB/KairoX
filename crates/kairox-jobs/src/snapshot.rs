//! Database snapshots (job types `db_snapshot` and `db_restore`).
//!
//! A snapshot is one file, `kairox-db-<time>.kxsnap`: zstd-compressed lines
//! of every row of every KairoX data table, as the database writes them out
//! itself (Cassandra `SELECT JSON`), so the copy needs nothing but the
//! connection KairoX already has. Kept like other job files (node disk or
//! the configured job storage), for `keep_days` (default 30, 0 = until
//! deleted). Lines:
//!
//! ```text
//! {"kind":"kairox-db-snapshot","version":1,...,"tables":[...]}   header
//! #table points                                                  section
//! {"series_id": 1, "row_time": 0, "ts": 5, "v": "0x00..."}       one row
//! #end {"points": 1, ...}                                        rows per table
//! ```
//!
//! A restore reads the whole file first and refuses one that is cut short
//! or damaged, then writes every row back. `merge` (default) overwrites rows
//! with the same key and keeps everything newer; `replace` empties the
//! tables first, so the data is exactly the snapshot (points written since
//! are gone). Either needs `confirm: "RESTORE"`; a dry run only checks the
//! file.

use crate::{Ctx, FileBody, Jobs, Outcome, Progress, SubmitError, describe, now_ms};
use futures::StreamExt;
use kairox_core::{Error, Result};
use kairox_storage::Snapshots;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};

pub const KIND: &str = "kairox-db-snapshot";
const ROWS_PER_WRITE: usize = 1000;

fn thirty() -> u32 {
    30
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotSpec {
    /// Days to keep the snapshot; 0 keeps it until deleted. Default 30.
    #[serde(default = "thirty")]
    pub keep_days: u32,
    /// Name of the file this snapshot was uploaded from (another
    /// installation's snapshot); set by `POST /api/v1/jobs/snapshots/upload`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uploaded: Option<String>,
}

impl Default for SnapshotSpec {
    fn default() -> Self {
        SnapshotSpec { keep_days: thirty(), uploaded: None }
    }
}

/// An uploaded snapshot file in the job's folder, before it is checked.
pub const UPLOAD: &str = "upload.kxsnap";

/// Check the first line of an uploaded file: a KairoX snapshot this
/// version can read. The whole file is checked by the job.
pub fn check_header(path: &std::path::Path) -> Result<()> {
    open(path).map(|_| ())
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreMode {
    /// Write the snapshot's rows over the current data; newer data stays.
    #[default]
    Merge,
    /// Empty the tables first: the data becomes exactly the snapshot.
    Replace,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreSpec {
    /// The `db_snapshot` job whose file to restore.
    pub snapshot: String,
    #[serde(default)]
    pub mode: RestoreMode,
    /// Only read and check the file.
    #[serde(default)]
    pub dry_run: bool,
    /// Must be `RESTORE` unless `dry_run`. Not stored.
    #[serde(default, skip_serializing)]
    pub confirm: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct Header {
    kind: String,
    version: u32,
    kairox: String,
    created: i64,
    source: String,
    tables: Vec<String>,
}

pub(crate) fn not_available() -> Error {
    Error::Storage("database snapshots need the Cassandra backend".into())
}

/// Check a restore request against the snapshot it names.
pub(crate) fn check_restore(jobs: &Jobs, r: &RestoreSpec) -> std::result::Result<(), SubmitError> {
    let bad = |m: &str| Err(SubmitError::Invalid(m.to_string()));
    let Some(job) = jobs.get(&r.snapshot) else { return bad("no such snapshot") };
    if !matches!(job.spec, crate::JobSpec::DbSnapshot(_)) || job.status != crate::Status::Succeeded {
        return bad("that job is not a finished database snapshot");
    }
    if !r.dry_run && r.confirm != "RESTORE" {
        return bad("type RESTORE to confirm: a restore overwrites stored data");
    }
    Ok(())
}

pub(crate) async fn run_snapshot(ctx: &Ctx, db: &dyn Snapshots) -> Result<Outcome> {
    let tables = db.snapshot_tables().await?;
    let created = now_ms();
    let name = format!("kairox-db-{created}.kxsnap");
    let path = ctx.dir().join(&name);
    let mut out = zstd::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&path)?), 3)?;
    let header = Header {
        kind: KIND.into(),
        version: 1,
        kairox: env!("CARGO_PKG_VERSION").into(),
        created,
        source: db.snapshot_source(),
        tables: tables.clone(),
    };
    writeln!(out, "{}", serde_json::to_string(&header).expect("json"))?;
    let mut progress = Progress { done: 0, total: tables.len() as u64, points: 0 };
    let mut counts = BTreeMap::new();
    for t in &tables {
        writeln!(out, "#table {t}")?;
        let mut reader = db.table_rows(t).await?;
        let mut n = 0u64;
        while let Some(rows) = reader.next_rows().await? {
            ctx.check()?;
            for r in &rows {
                if r.contains('\n') {
                    return Err(Error::Storage(format!("{t}: a row holds a line break")));
                }
                writeln!(out, "{r}")?;
            }
            n += rows.len() as u64;
            progress.points += rows.len() as u64;
            ctx.progress(progress.clone()).await;
            ctx.pace(progress.points).await;
        }
        counts.insert(t.clone(), n);
        progress.done += 1;
        ctx.progress(progress.clone()).await;
    }
    writeln!(out, "#end {}", serde_json::to_string(&counts).expect("json"))?;
    out.finish()?.into_inner().map_err(|e| Error::Storage(e.to_string()))?.sync_all()?;
    Ok(Outcome {
        files: vec![describe(&path)?],
        summary: json!({"source": header.source, "tables": counts, "rows": progress.points}),
    })
}

/// An uploaded snapshot: read it completely and check every table's row
/// count; only then is it listed as a snapshot that can be restored.
pub(crate) async fn run_upload(ctx: &Ctx) -> Result<Outcome> {
    let upload = ctx.dir().join(UPLOAD);
    let p = upload.clone();
    let checked = tokio::task::spawn_blocking(move || verify(&p)).await.map_err(|e| Error::Storage(e.to_string()))?;
    let (header, counts) = match checked {
        Ok(x) => x,
        Err(e) => {
            let _ = std::fs::remove_file(&upload);
            return Err(e);
        }
    };
    let path = ctx.dir().join(format!("kairox-db-{}.kxsnap", header.created));
    std::fs::rename(&upload, &path)?;
    let rows: u64 = counts.values().sum();
    Ok(Outcome {
        files: vec![describe(&path)?],
        summary: json!({
            "source": header.source,
            "tables": counts,
            "rows": rows,
            "snapshot_created": header.created,
            "snapshot_kairox": header.kairox,
        }),
    })
}

/// The snapshot file of job `id`, on this node's disk (copied from object
/// storage when needed).
async fn fetch(ctx: &Ctx, id: &str) -> Result<std::path::PathBuf> {
    let jobs = Jobs { inner: ctx.jobs.clone() };
    let job = jobs.get(id).ok_or_else(|| Error::Storage("the snapshot was deleted".into()))?;
    let file = job.files.first().ok_or_else(|| Error::Storage("the snapshot has no file".into()))?;

    match jobs.open_file(id, &file.name).await? {
        Some(FileBody::Local(p)) => Ok(p),
        Some(FileBody::Remote { mut stream, .. }) => {
            let p = ctx.dir().join("snapshot.kxsnap");
            let mut f = tokio::io::BufWriter::new(tokio::fs::File::create(&p).await?);
            while let Some(chunk) = stream.next().await {
                ctx.check()?;
                tokio::io::AsyncWriteExt::write_all(&mut f, &chunk?).await?;
            }
            tokio::io::AsyncWriteExt::flush(&mut f).await?;
            Ok(p)
        }
        None => Err(Error::Storage(match jobs.held_elsewhere(&job) {
            Some(node) => format!(
                "the snapshot file is on server {node}: restore it there, or keep job files in shared storage (Settings > Background jobs > Storage location)"
            ),
            None => "the snapshot file is gone".into(),
        })),
    }
}

type Lines = std::io::Lines<BufReader<zstd::Decoder<'static, BufReader<std::fs::File>>>>;

fn open(path: &std::path::Path) -> Result<(Header, Lines)> {
    let damaged = || Error::Storage("not a KairoX database snapshot, or damaged".into());
    let mut lines = BufReader::new(zstd::Decoder::new(std::fs::File::open(path)?)?).lines();
    let first = lines.next().ok_or_else(damaged)?.map_err(|_| damaged())?;
    let h: Header = serde_json::from_str(&first).map_err(|_| damaged())?;
    if h.kind != KIND {
        return Err(damaged());
    }
    if h.version > 1 {
        return Err(Error::Storage(format!("snapshot format {} is newer than this KairoX", h.version)));
    }
    Ok((h, lines))
}

/// Read the whole file: rows per table, checked against its `#end` line.
fn verify(path: &std::path::Path) -> Result<(Header, BTreeMap<String, u64>)> {
    let cut = || Error::Storage("the snapshot is cut short or damaged".into());
    let (h, lines) = open(path)?;
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut table: Option<String> = None;
    let mut end = None;
    for line in lines {
        let line = line.map_err(|_| cut())?;
        if end.is_some() {
            return Err(cut());
        }
        if let Some(t) = line.strip_prefix("#table ") {
            table = Some(t.to_string());
            counts.entry(t.to_string()).or_default();
        } else if let Some(e) = line.strip_prefix("#end ") {
            end = Some(serde_json::from_str::<BTreeMap<String, u64>>(e).map_err(|_| cut())?);
        } else {
            let t = table.as_ref().ok_or_else(cut)?;
            *counts.get_mut(t).expect("counted") += 1;
        }
    }
    if end.as_ref() != Some(&counts) {
        return Err(cut());
    }
    Ok((h, counts))
}

pub(crate) async fn run_restore(ctx: &Ctx, spec: &RestoreSpec, db: &dyn Snapshots) -> Result<Outcome> {
    let path = fetch(ctx, &spec.snapshot).await?;
    let p = path.clone();
    let (header, counts) =
        tokio::task::spawn_blocking(move || verify(&p)).await.map_err(|e| Error::Storage(e.to_string()))??;
    let current = db.snapshot_tables().await?;
    let unknown: Vec<&String> = counts.keys().filter(|t| !current.contains(t)).collect();
    let total: u64 = counts.iter().filter(|(t, _)| current.contains(t)).map(|(_, n)| n).sum();
    let mut summary = json!({
        "dry_run": spec.dry_run,
        "mode": spec.mode,
        "snapshot_created": header.created,
        "snapshot_kairox": header.kairox,
        "tables": counts,
        "skipped_tables": unknown,
        "rows": total,
    });
    if spec.dry_run {
        return Ok(Outcome { files: vec![], summary });
    }
    tracing::warn!(snapshot = spec.snapshot, mode = ?spec.mode, "restoring the database from a snapshot");
    if spec.mode == RestoreMode::Replace {
        for t in &current {
            ctx.check()?;
            db.truncate_table(t).await?;
        }
    }
    let mut progress = Progress { done: 0, total, points: 0 };
    let (_, mut lines) = open(&path)?;
    let mut table: Option<String> = None;
    let mut batch: Vec<String> = Vec::with_capacity(ROWS_PER_WRITE);
    loop {
        let line = lines.next().transpose()?;
        let section = line.as_deref().is_none_or(|l| l.starts_with('#'));
        if (section || batch.len() >= ROWS_PER_WRITE) && !batch.is_empty() {
            let t = table.as_deref().expect("rows follow a table line");
            ctx.check()?;
            db.insert_rows(t, &batch).await?;
            progress.points += batch.len() as u64;
            progress.done = progress.points;
            batch.clear();
            ctx.progress(progress.clone()).await;
            ctx.pace(progress.points).await;
        }
        let Some(line) = line else { break };
        if let Some(t) = line.strip_prefix("#table ") {
            table = current.contains(&t.to_string()).then(|| t.to_string());
        } else if !line.starts_with('#') && table.is_some() {
            batch.push(line);
        }
    }
    db.restored();
    summary["restored"] = json!(progress.points);
    Ok(Outcome { files: vec![], summary })
}
