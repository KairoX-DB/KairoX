//! Events and alarm steps in exports and imports. The KairoX Events add-on
//! has them (ADR 0025); [`EventFiles`] is how a job reaches it.
//!
//! An export writes them to a file of their own, `events.jsonl`, one event
//! per line with everything needed to save it again. An import recognises
//! such lines in any JSON lines or JSON file.

use crate::export::{Compression, ExportSpec, Format, Out};
use crate::{Ctx, JobFile, Progress, crypt, describe};
use async_trait::async_trait;
use kairox_auth::MetricPattern;
use kairox_core::{Error, Result};
use serde_json::{Value as J, json};
use std::collections::BTreeSet;
use std::io::Write;

/// Time read at once, per stream.
pub(crate) const WINDOW_MS: i64 = 24 * 3600 * 1000;
/// Events saved in one call.
pub(crate) const CHUNK_ROWS: usize = 1000;
/// The same in bytes of JSON; the add-on takes at most 32 MB.
pub(crate) const CHUNK_BYTES: usize = 8 << 20;
/// 1980 and 2200: the add-on has nothing outside.
const FIRST_MS: i64 = 315_532_800_000;
const LAST_MS: i64 = 7_258_118_399_999;

/// Some events of a stream, and where to go on.
pub type Rows = (Vec<J>, Option<String>);

/// The event store, for jobs.
#[async_trait]
pub trait EventFiles: Send + Sync {
    /// The names of all streams.
    async fn streams(&self) -> Result<Vec<String>>;

    /// Events of a stream from `start` to `end` (ms since the epoch, both
    /// included), oldest first. `after`: where the call before stopped.
    async fn export(&self, stream: &str, start: i64, end: i64, after: Option<&str>) -> Result<Rows>;

    /// Save these rows, or only check them. Returns the refused ones: their
    /// place in the list and why.
    async fn import(&self, rows: &[J], dry_run: bool) -> Result<Vec<(usize, String)>>;
}

pub(crate) fn not_available() -> Error {
    Error::Storage(
        "events need the KairoX Events add-on on this server; an administrator can install it on the Events page"
            .into(),
    )
}

/// Is this record of an import file an event? A metric has `datapoints` or
/// a `timestamp`, never both a `stream` and a `time`.
pub(crate) fn is_event(v: &J) -> bool {
    v["stream"].is_string() && !v["time"].is_null() && v["datapoints"].is_null()
}

/// How many days of streams the export reads, for its progress.
pub(crate) fn windows(spec: &ExportSpec, end: i64) -> u64 {
    let (start, end) = (spec.start.max(FIRST_MS), end.min(LAST_MS));
    if start > end { 0 } else { ((end - start) / WINDOW_MS + 1) as u64 }
}

/// The streams the export names, sorted, and the names that don't exist.
pub(crate) async fn resolve(from: &dyn EventFiles, asked: &[String]) -> Result<(Vec<String>, Vec<String>)> {
    let all: BTreeSet<String> = from.streams().await?.into_iter().collect();
    let (mut names, mut missing) = (BTreeSet::new(), vec![]);
    for a in asked {
        if a.contains('*') {
            let p = MetricPattern::new(a);
            names.extend(all.iter().filter(|n| p.matches(n)).cloned());
        } else if all.contains(a) {
            names.insert(a.clone());
        } else {
            missing.push(a.clone());
        }
    }
    Ok((names.into_iter().collect(), missing))
}

/// Write the events file. Returns it, the events in it, and the manifest's
/// entry per stream.
pub(crate) async fn write_file(
    ctx: &Ctx,
    spec: &ExportSpec,
    end: i64,
    streams: &[String],
    key: Option<&crypt::Key>,
    progress: &mut Progress,
) -> Result<(JobFile, u64, Vec<J>)> {
    let from = ctx.jobs.events.get().ok_or_else(not_available)?;
    // Parquet compresses its own file; this one is always JSON lines.
    let compression = if spec.format == Format::Parquet { Compression::Zstd } else { spec.compression };
    let enc = if key.is_some() { crypt::SUFFIX } else { "" };
    let path = ctx.dir().join(format!("events.jsonl{}{enc}", compression.suffix()));
    let mut out = Out::create(&path, compression, key)?;
    let (start, end) = (spec.start.max(FIRST_MS), end.min(LAST_MS));
    let (mut total, mut per_stream) = (0u64, vec![]);
    for stream in streams {
        let mut events = 0u64;
        let mut w = start;
        while w <= end {
            let w_end = w.saturating_add(WINDOW_MS - 1).min(end);
            let mut after: Option<String> = None;
            loop {
                ctx.check()?;
                let (rows, next) = from.export(stream, w, w_end, after.as_deref()).await?;
                for r in &rows {
                    serde_json::to_writer(&mut out, r).map_err(std::io::Error::other)?;
                    out.write_all(b"\n")?;
                }
                events += rows.len() as u64;
                ctx.pace(progress.points + total + events).await;
                after = next;
                if after.is_none() {
                    break;
                }
            }
            progress.done += 1;
            ctx.progress(progress.clone()).await;
            w = w_end + 1;
        }
        total += events;
        per_stream.push(json!({"name": stream, "events": events}));
    }
    out.finish()?;
    Ok((describe(&path)?, total, per_stream))
}
