//! Compression rules (`/api/v1/compression`): deadband and swinging door
//! at ingest ([`kairox_ingest::compression`]).
//!
//! | Endpoint                                 | Notes                                      |
//! |------------------------------------------|--------------------------------------------|
//! | `GET    /api/v1/compression`             | on or off, and the rules                   |
//! | `POST   /api/v1/compression/rules`       | add or replace a rule (admin)              |
//! | `DELETE /api/v1/compression/rules/{metric}` | remove a rule (admin)                   |
//! | `GET    /api/v1/compression/stats`       | values received and stored, per metric     |
//! | `POST   /api/v1/compression/preview`     | try a rule on stored data, nothing changes |
//!
//! Rules live in the metadata store (service [`SERVICE`]), so every node
//! applies the same ones; each node re-reads them every
//! [`RELOAD_EVERY`] and applies a change at once on the node that made it.

use crate::{AccessExt, Api, Ctx, auth, errors, now_ms, parse_json, storage_error};
use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use kairox_auth::Permission;
use kairox_core::WriteBatch;
use kairox_ingest::compression::{Compressor, Rule};
use kairox_storage::TagFilter;
use serde::Deserialize;
use serde_json::{Value as J, json};
use std::collections::BTreeMap;
use std::time::Duration;

pub const SERVICE: &str = "_compression";
const KEY: &str = "rule";
/// How often each node re-reads the rules.
pub const RELOAD_EVERY: Duration = Duration::from_secs(30);
/// How often held values are checked.
const FLUSH_EVERY: Duration = Duration::from_secs(5);
/// Most points a preview reads.
pub const PREVIEW_MAX_POINTS: usize = 2_000_000;
/// Default for `[compression] hold_secs`.
pub const DEFAULT_HOLD_SECS: u64 = 300;
/// Default for `[compression] max_series`.
pub const DEFAULT_MAX_SERIES: usize = 1_000_000;

/// Every stored rule, sorted by metric.
pub async fn stored_rules(store: &dyn kairox_storage::Storage) -> kairox_core::Result<Vec<Rule>> {
    let mut out = Vec::new();
    for k in store.meta_keys(SERVICE, KEY).await? {
        if let Some(r) = store.meta_get(SERVICE, KEY, &k).await?.and_then(|t| serde_json::from_str::<Rule>(&t).ok()) {
            out.push(r);
        }
    }
    out.sort_by(|a, b| a.metric.cmp(&b.metric));
    Ok(out)
}

impl Api {
    pub fn compressor(&self) -> &Compressor {
        &self.compressor
    }

    /// How long a held value may wait before it is stored.
    pub fn set_compression_hold(&self, d: Duration) {
        self.compression_hold_ms.store(d.as_millis() as u64, std::sync::atomic::Ordering::Relaxed);
    }

    /// Turn compression on or off (off stores held values first).
    pub async fn set_compression_enabled(&self, on: bool) {
        let out = self.compressor.set_enabled(on);
        self.write_released(out).await;
    }

    /// Read the rules from the store and apply them if they changed.
    pub async fn reload_compression_rules(&self) -> kairox_core::Result<()> {
        let rules = stored_rules(self.store.as_ref()).await?;
        let mut cur = self.compression_rules.lock().await;
        if *cur != rules {
            let out = self.compressor.set_rules(&rules);
            *cur = rules;
            drop(cur);
            self.write_released(out).await;
        }
        Ok(())
    }

    /// Store every held value: call before shutdown.
    pub async fn flush_compression(&self) {
        let out = self.compressor.flush_all();
        self.write_released(out).await;
    }

    /// Write held values the compressor released.
    async fn write_released(&self, batches: Vec<WriteBatch>) {
        if batches.is_empty() {
            return;
        }
        let n: usize = batches.iter().map(|b| b.points.len()).sum();
        let names: Vec<String> = batches.iter().map(|b| b.name.clone()).collect();
        match self.store.write(batches).await {
            Ok(()) => {
                for name in names {
                    self.cache.invalidate(&name);
                }
            }
            Err(e) => tracing::warn!(points = n, error = %e, "storing held compression values failed; they are lost"),
        }
    }
}

/// Load the rules, then keep them current and store held values on time.
pub fn spawn(api: Ctx) {
    tokio::spawn(async move {
        if let Err(e) = api.reload_compression_rules().await {
            tracing::warn!(error = %e, "reading compression rules failed; retrying");
        }
        let mut tick = tokio::time::interval(FLUSH_EVERY);
        let mut last_reload = std::time::Instant::now();
        loop {
            tick.tick().await;
            let hold = api.compression_hold_ms.load(std::sync::atomic::Ordering::Relaxed) as i64;
            let out = api.compressor.flush_due(now_ms(), hold);
            api.write_released(out).await;
            if last_reload.elapsed() >= RELOAD_EVERY {
                last_reload = std::time::Instant::now();
                if let Err(e) = api.reload_compression_rules().await {
                    tracing::warn!(error = %e, "reading compression rules failed");
                }
            }
        }
    });
}

pub async fn list(State(api): State<Ctx>, access: AccessExt) -> Response {
    match stored_rules(api.store.as_ref()).await {
        Ok(mut rules) => {
            // Rules name metrics: only those the caller may read (a pattern
            // counts as a name here).
            if let Some(a) = &access {
                rules.retain(|r| a.sees(vec![r.metric.clone()]));
            }
            Json(json!({"enabled": api.compressor.enabled(), "rules": rules})).into_response()
        }
        Err(e) => storage_error(e),
    }
}

fn rule_from(body: &Bytes) -> Result<Rule, Response> {
    let b = parse_json(body)?;
    let r: Rule =
        serde_json::from_value(b).map_err(|e| errors(StatusCode::BAD_REQUEST, vec![format!("invalid rule: {e}")]))?;
    r.validate().map_err(|e| errors(StatusCode::BAD_REQUEST, vec![e]))?;
    Ok(r)
}

pub async fn put(State(api): State<Ctx>, body: Bytes) -> Response {
    let rule = match rule_from(&body) {
        Ok(r) => r,
        Err(r) => return r,
    };
    let text = match serde_json::to_string(&rule) {
        Ok(t) => t,
        Err(e) => return errors(StatusCode::INTERNAL_SERVER_ERROR, vec![e.to_string()]),
    };
    if let Err(e) = api.store.meta_put(SERVICE, KEY, &rule.metric, &text).await {
        return storage_error(e);
    }
    if let Err(e) = api.reload_compression_rules().await {
        return storage_error(e);
    }
    let target = rule.metric.clone();
    auth::noted((StatusCode::OK, Json(rule)).into_response(), Some(target), "")
}

pub async fn remove(State(api): State<Ctx>, Path(metric): Path<String>) -> Response {
    match api.store.meta_get(SERVICE, KEY, &metric).await {
        Ok(Some(_)) => {}
        Ok(None) => return errors(StatusCode::NOT_FOUND, vec![format!("no compression rule for {metric}")]),
        Err(e) => return storage_error(e),
    }
    if let Err(e) = api.store.meta_delete(SERVICE, KEY, &metric).await {
        return storage_error(e);
    }
    if let Err(e) = api.reload_compression_rules().await {
        return storage_error(e);
    }
    auth::noted(StatusCode::NO_CONTENT.into_response(), Some(metric), "")
}

pub async fn stats(State(api): State<Ctx>, access: AccessExt) -> Response {
    let s = api.compressor.stats();
    let ratio = |received: u64, stored: u64| if stored == 0 { J::Null } else { json!(received as f64 / stored as f64) };
    let names: Vec<String> = s.metrics.iter().map(|(m, _)| m.clone()).collect();
    let readable: std::collections::HashSet<String> = match &access {
        Some(a) => a.readable(names).into_iter().collect(),
        None => names.into_iter().collect(),
    };
    let metrics: Vec<J> = s
        .metrics
        .iter()
        .filter(|(m, _)| readable.contains(m))
        .map(|(m, c)| {
            let rule = api.compressor.rule_for(m).map(|r| r.metric);
            json!({"metric": m, "rule": rule, "received": c.received, "stored": c.stored, "ratio": ratio(c.received, c.stored)})
        })
        .collect();
    Json(json!({
        "enabled": s.enabled,
        "received": s.received,
        "stored": s.stored,
        "ratio": ratio(s.received, s.stored),
        "held": s.held,
        "series": s.series,
        "untracked": s.untracked,
        "metrics": metrics,
    }))
    .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    metric: String,
    mode: kairox_ingest::compression::Mode,
    deviation: f64,
    #[serde(default)]
    max_interval_ms: i64,
    #[serde(default)]
    tags: BTreeMap<String, String>,
    start_absolute: i64,
    end_absolute: Option<i64>,
}

/// Run a rule over stored data and report what it would keep.
pub async fn preview(State(api): State<Ctx>, access: AccessExt, body: Bytes) -> Response {
    let p: Preview = match parse_json(&body).and_then(|b| {
        serde_json::from_value(b).map_err(|e| errors(StatusCode::BAD_REQUEST, vec![format!("invalid preview: {e}")]))
    }) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let rule = Rule {
        metric: p.metric.clone(),
        mode: p.mode,
        deviation: p.deviation,
        max_interval_ms: p.max_interval_ms,
        note: String::new(),
    };
    if let Err(e) = rule.validate() {
        return errors(StatusCode::BAD_REQUEST, vec![e]);
    }
    if rule.prefix().is_some() {
        return errors(StatusCode::BAD_REQUEST, vec!["preview one metric, not a prefix".into()]);
    }
    if let Err(r) = auth::check_access(&access, [p.metric.as_str()], Permission::Read) {
        return r;
    }
    let end = p.end_absolute.unwrap_or_else(now_ms);
    if end < p.start_absolute {
        return errors(StatusCode::BAD_REQUEST, vec!["end_absolute must not be before start_absolute".into()]);
    }
    let mut filter = TagFilter::all();
    for (k, v) in &p.tags {
        filter.tags.insert(k.clone(), vec![v.clone()]);
    }
    let _slot = match crate::admission::query_slot(&api).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    let store = auth::store_for(&access, &api.store);
    let found = match store.scan(&p.metric, p.start_absolute, end, &filter).await {
        Ok(f) => f,
        Err(e) => return storage_error(e),
    };
    let total: usize = found.iter().map(|s| s.points.len()).sum();
    if total > PREVIEW_MAX_POINTS {
        return errors(
            StatusCode::BAD_REQUEST,
            vec![format!(
                "the range holds {total} points; preview at most {PREVIEW_MAX_POINTS} (choose a shorter range or tags)"
            )],
        );
    }
    let c = Compressor::new(usize::MAX);
    c.set_rules(&[rule]);
    let series = found.len();
    let mut kept_sample = Vec::new();
    let mut original_sample = Vec::new();
    // A sample of the first series, for a chart: original and kept.
    if let Some(first) = found.first() {
        original_sample = first.points.iter().take(2000).map(|p| json!([p.ts, p.value])).collect();
    }
    let mut stored = 0usize;
    for (i, s) in found.into_iter().enumerate() {
        let mut b = vec![WriteBatch { name: p.metric.clone(), tags: s.tags, points: s.points }];
        c.apply(&mut b, 0);
        let mut pts: Vec<kairox_core::Point> = b.into_iter().flat_map(|b| b.points).collect();
        pts.extend(c.flush_all().into_iter().flat_map(|b| b.points));
        stored += pts.len();
        if i == 0 {
            let last = original_sample.last().and_then(|v| v[0].as_i64()).unwrap_or(i64::MAX);
            kept_sample = pts.iter().filter(|p| p.ts <= last).map(|p| json!([p.ts, p.value])).collect();
        }
    }
    Json(json!({
        "series": series,
        "received": total,
        "stored": stored,
        "ratio": if stored == 0 { J::Null } else { json!(total as f64 / stored as f64) },
        "sample": {"original": original_sample, "kept": kept_sample},
    }))
    .into_response()
}
