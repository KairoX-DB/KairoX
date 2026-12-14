//! Pack stored points into compressed blocks (job type `pack_blocks`,
//! ADR 0019).
//!
//! Goes through every series of the chosen metrics and packs each closed
//! hour (one that ended at least `min_age_hours` ago) into one Gorilla
//! block, deleting the rows it replaces. Queries read the same points
//! before, during and after; new writes keep going to rows and are packed
//! by a later run (schedule it daily). A dry run reports what would be
//! packed and the expected size without writing anything.
//!
//! Safe to stop at any time: an hour is either still rows, or a block that
//! holds everything (and maybe some rows that duplicate it). Only one pack
//! job runs at a time in the whole cluster (a two-minute lease in storage,
//! renewed while the job runs).

use crate::{Ctx, Outcome, Progress, now_ms};
use kairox_auth::MetricPattern;
use kairox_core::{Error, Result};
use kairox_storage::{BlockPacking, PackStats, TagFilter};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;

const HOUR: i64 = 3_600_000;
const LEASE: &str = "pack_blocks";
const LEASE_TTL: Duration = Duration::from_secs(120);

fn default_age() -> u32 {
    24
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackSpec {
    /// Metric names, or patterns with `*`. Empty: every metric.
    #[serde(default)]
    pub metrics: Vec<String>,
    /// Only hours that ended at least this long ago (1 to 8760). Default 24.
    #[serde(default = "default_age")]
    pub min_age_hours: u32,
    /// Count what would be packed, write nothing.
    #[serde(default)]
    pub dry_run: bool,
    /// Hours before this time are packed; set when the job is submitted.
    #[serde(default)]
    pub before: Option<i64>,
}

impl Default for PackSpec {
    fn default() -> Self {
        PackSpec { metrics: vec![], min_age_hours: default_age(), dry_run: false, before: None }
    }
}

impl PackSpec {
    pub fn validate(&mut self) -> std::result::Result<(), String> {
        self.metrics.retain(|m| !m.trim().is_empty());
        if !(1..=8760).contains(&self.min_age_hours) {
            return Err("min_age_hours must be between 1 and 8760".into());
        }
        self.before = Some(now_ms() - self.min_age_hours as i64 * HOUR);
        Ok(())
    }
}

pub(crate) fn not_available() -> Error {
    Error::Storage("compressed blocks need the Cassandra backend".into())
}

pub(crate) async fn run(ctx: &Ctx, spec: &PackSpec, packer: &dyn BlockPacking) -> Result<Outcome> {
    let before = spec.before.ok_or_else(|| Error::Storage("no end".into()))?;
    let holder = format!("job/{}", ctx.id);
    let lease = || async {
        match ctx.store().try_lease(LEASE, &holder, LEASE_TTL).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(Error::Storage("another pack_blocks job is running in the cluster".into())),
            Err(e) => Err(e),
        }
    };
    lease().await?;
    let all = ctx.store().metric_names().await?;
    let names: Vec<String> = if spec.metrics.is_empty() {
        all
    } else {
        let pats: Vec<MetricPattern> = spec.metrics.iter().map(|m| MetricPattern::new(m.trim())).collect();
        all.into_iter().filter(|n| pats.iter().any(|p| p.matches(n))).collect()
    };
    let mut series = vec![];
    for name in &names {
        for tags in ctx.store().series(name, &TagFilter::all(), i64::MIN / 2, before).await? {
            series.push((name.clone(), tags));
        }
    }
    let mut progress = Progress { done: 0, total: series.len() as u64, points: 0 };
    ctx.progress(progress.clone()).await;
    let mut total = PackStats::default();
    let mut per_metric: std::collections::BTreeMap<String, PackStats> = Default::default();
    let mut renewed = std::time::Instant::now();
    for (name, tags) in &series {
        for part in packer.pack_parts(name, tags, before).await? {
            ctx.check()?;
            if renewed.elapsed() > LEASE_TTL / 4 {
                lease().await?;
                renewed = std::time::Instant::now();
            }
            let st = packer.pack_part(name, tags, part, before, spec.dry_run).await?;
            progress.points += st.points + st.kept_rows;
            total.add(&st);
            per_metric.entry(name.clone()).or_default().add(&st);
            ctx.pace(progress.points).await;
        }
        progress.done += 1;
        ctx.progress(progress.clone()).await;
    }
    let ratio = |s: &PackStats| {
        if s.block_bytes == 0 { serde_json::Value::Null } else { json!(s.row_bytes as f64 / s.block_bytes as f64) }
    };
    let metrics: Vec<_> = per_metric
        .iter()
        .map(|(n, s)| json!({"name": n, "points": s.points, "kept_rows": s.kept_rows, "ratio": ratio(s)}))
        .collect();
    Ok(Outcome {
        files: vec![],
        summary: json!({
            "dry_run": spec.dry_run,
            "before": before,
            "series": series.len(),
            "hours": total.windows,
            "points": total.points,
            "kept_rows": total.kept_rows,
            "skipped_hours": total.skipped,
            "row_bytes": total.row_bytes,
            "block_bytes": total.block_bytes,
            "ratio": ratio(&total),
            "metrics": metrics,
        }),
    })
}
