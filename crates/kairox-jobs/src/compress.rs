//! Compress stored data: run a deadband or swinging-door rule over points
//! already in storage and delete the ones the rule would not have kept.
//!
//! Safe to stop at any time: only points *between* two kept points are
//! deleted, and a kept point is never touched, so a job cut short leaves
//! the data partly compressed, never with a hole. Storage space comes back
//! once Cassandra has compacted the deletions (after `gc_grace_seconds`).

use crate::{Ctx, Outcome, Progress, now_ms};
use kairox_auth::MetricPattern;
use kairox_core::{Error, Result, Tags, Timestamp, WriteBatch};
use kairox_ingest::compression::{Compressor, Rule};
use kairox_storage::TagFilter;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};

const WINDOW_MS: i64 = 24 * 3600 * 1000;
/// Data younger than this is left alone: live writes may still arrive in it.
pub const SETTLE_MS: i64 = 10 * 60 * 1000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompressSpec {
    /// Metric names, or patterns with `*` (`boiler.*`).
    pub metrics: Vec<String>,
    /// Only series whose tags match: each tag maps to accepted values.
    #[serde(default)]
    pub tags: BTreeMap<String, Vec<String>>,
    /// Milliseconds since the epoch, inclusive.
    pub start: i64,
    /// Inclusive; at most 10 minutes before the job was submitted.
    pub end: Option<i64>,
    /// The rule to apply (its `metric` is ignored).
    pub rule: Rule,
    /// Count what would go without deleting anything.
    #[serde(default)]
    pub dry_run: bool,
}

impl CompressSpec {
    pub fn validate(&mut self) -> std::result::Result<(), String> {
        self.metrics.retain(|m| !m.trim().is_empty());
        if self.metrics.is_empty() {
            return Err("name at least one metric or pattern".into());
        }
        // The rule is applied to each metric by name.
        self.rule.metric = "compress".into();
        self.rule.validate()?;
        let latest = now_ms() - SETTLE_MS;
        let end = self.end.unwrap_or(latest).min(latest);
        self.end = Some(end);
        if end < self.start {
            return Err("the range must end before the last 10 minutes and after its start".into());
        }
        Ok(())
    }
}

/// Per series: the last point known to be kept, and points seen after it.
#[derive(Default)]
struct Track {
    last_kept: Option<Timestamp>,
    /// Points read but not yet decided, as (ts) in order.
    pending: Vec<Timestamp>,
}

pub(crate) async fn run(ctx: &Ctx, spec: &CompressSpec) -> Result<Outcome> {
    let end = spec.end.ok_or_else(|| Error::Storage("no end".into()))?;
    let all = ctx.store().metric_names().await?;
    let mut names = std::collections::BTreeSet::new();
    for m in &spec.metrics {
        let m = m.trim();
        if m.contains('*') {
            let p = MetricPattern::new(m);
            names.extend(all.iter().filter(|n| p.matches(n)).cloned());
        } else if all.binary_search_by(|n| n.as_str().cmp(m)).is_ok() {
            names.insert(m.to_string());
        }
    }
    let filter = TagFilter { tags: spec.tags.clone() };
    let windows = ((end - spec.start) / WINDOW_MS + 1) as u64;
    let mut progress = Progress { done: 0, total: names.len() as u64 * windows, points: 0 };
    let (mut read, mut kept, mut deleted) = (0u64, 0u64, 0u64);
    let mut per_metric = vec![];
    for name in &names {
        let c = Compressor::new(usize::MAX);
        c.set_rules(&[Rule { metric: name.clone(), ..spec.rule.clone() }]);
        let mut tracks: HashMap<Tags, Track> = HashMap::new();
        let (r0, k0, d0) = (read, kept, deleted);
        let mut w = spec.start;
        while w <= end {
            ctx.check()?;
            let w_end = w.saturating_add(WINDOW_MS - 1).min(end);
            let mut batches = vec![];
            for s in ctx.store().scan(name, w, w_end, &filter).await? {
                read += s.points.len() as u64;
                progress.points += s.points.len() as u64;
                let t = tracks.entry(s.tags.clone()).or_default();
                t.pending.extend(s.points.iter().map(|p| p.ts));
                batches.push(WriteBatch { name: name.clone(), tags: s.tags, points: s.points });
            }
            c.apply(&mut batches, 0);
            deleted += settle(ctx, name, &mut tracks, batches, spec.dry_run, &mut kept).await?;
            progress.done += 1;
            ctx.progress(progress.clone()).await;
            ctx.pace(progress.points).await;
            w = w_end + 1;
        }
        // The last value of each series is kept.
        let rest = c.flush_all();
        deleted += settle(ctx, name, &mut tracks, rest, spec.dry_run, &mut kept).await?;
        // Points after a series' last kept one stay.
        let tail: u64 = tracks.values().map(|t| t.pending.len() as u64).sum();
        kept += tail;
        per_metric.push(json!({
            "name": name, "series": tracks.len(),
            "read": read - r0, "kept": kept - k0, "deleted": deleted - d0,
        }));
    }
    Ok(Outcome {
        files: vec![],
        summary: json!({
            "dry_run": spec.dry_run,
            "metrics": per_metric,
            "read": read,
            "kept": kept,
            "deleted": deleted,
            "ratio": if kept == 0 { serde_json::Value::Null } else { json!(read as f64 / kept as f64) },
        }),
    })
}

/// Points of `kept` batches are decided: everything pending before each of
/// them goes, they stay. Returns how many points were (or would be) deleted.
async fn settle(
    ctx: &Ctx,
    name: &str,
    tracks: &mut HashMap<Tags, Track>,
    kept_batches: Vec<WriteBatch>,
    dry_run: bool,
    kept: &mut u64,
) -> Result<u64> {
    let mut by_series: HashMap<Tags, Vec<Timestamp>> = HashMap::new();
    for b in kept_batches {
        by_series.entry(b.tags).or_default().extend(b.points.iter().map(|p| p.ts));
    }
    let mut deleted = 0u64;
    for (tags, mut ts) in by_series {
        ts.sort_unstable();
        let Some(t) = tracks.get_mut(&tags) else { continue };
        let mut gaps = vec![];
        for k in ts {
            // Pending points before `k` are dropped; `k` itself is kept.
            let cut = t.pending.partition_point(|&p| p < k);
            let dropped = &t.pending[..cut];
            // Only ever between two kept points: before the first one
            // nothing is deleted.
            if let (Some(l), Some(&first), Some(&last)) = (t.last_kept, dropped.first(), dropped.last()) {
                gaps.push((first.max(l + 1), last.min(k - 1)));
                deleted += dropped.len() as u64;
            } else {
                *kept += dropped.len() as u64;
            }
            let keep_hit = t.pending.get(cut) == Some(&k);
            t.pending.drain(..cut + usize::from(keep_hit));
            t.last_kept = Some(k);
            *kept += 1;
        }
        if !dry_run && !gaps.is_empty() {
            ctx.store().delete_series_ranges(name, &tags, &gaps).await?;
        }
    }
    Ok(deleted)
}
