//! KairosDB query JSON: `POST /api/v1/datapoints/query`, `.../query/tags`
//! and `.../delete`. Validation, tag filters, group by tag, time, value and
//! bin ([`group`]), the aggregator chain ([`agg`]), limit and order.
//!
//! Data quality (KairoX extension): values with bad quality are left out
//! before aggregators run, as OPC UA aggregates do, and the historian
//! aggregates do not reach across them ([`historian`]); raw queries return
//! every value. `"include_quality": true` on a raw metric query returns values as
//! `[timestamp, value, quality]`; `"include_server_time": true` as
//! `[timestamp, value, quality, server_timestamp]` (`null` when the value
//! has none). The timestamp is always the source timestamp.
//!
//! Across-series aggregation (KairoX extension): `across_series` runs the
//! aggregator chain on each series on its own, then combines the series per
//! time bucket ([`across`]).

pub mod across;
pub mod agg;
pub mod annotations;
pub mod assets;
pub mod cache;
pub mod corrections;
pub mod fold;
pub mod group;
pub mod historian;
pub mod rollup;
pub mod time;
mod types;

use across::{Across, Combined};
use agg::{Aggregator, AggregatorSpec, is_gap};
use fold::Fold;
use futures::{StreamExt, TryStreamExt};
use group::Grouper;
use kairox_core::{Point, Quality, RelTime, Tags, Value, WriteBatch};
use kairox_storage::{ScanOptions, SeriesData, Storage, TagFilter};
use serde::Deserialize;
use serde_json::{Map, Value as J, json};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Why a query failed.
#[derive(Debug)]
pub enum QueryError {
    /// The request is invalid; maps to HTTP 400 with these messages.
    Invalid(Vec<String>),
    /// The backend failed; maps to HTTP 500 (or 503 when unavailable).
    Storage(kairox_core::Error),
    /// The query read more than [`QueryEnv::max_points`] points.
    TooManyPoints(u64),
    /// The query read more than [`QueryEnv::long_after`] points and stopped.
    /// Run it again (with the same `now`) as a long query; `save_as` writes
    /// the same points twice at worst.
    Long,
}

impl From<kairox_core::Error> for QueryError {
    fn from(e: kairox_core::Error) -> Self {
        QueryError::Storage(e)
    }
}

#[derive(Deserialize)]
pub struct QueryRequest {
    pub start_absolute: Option<i64>,
    pub start_relative: Option<RelTime>,
    pub end_absolute: Option<i64>,
    pub end_relative: Option<RelTime>,
    #[serde(default)]
    pub metrics: Vec<MetricQuery>,
    /// Seconds a cached read of the same metric, range and tags may be
    /// reused (see [`cache`]). Unset: no cache.
    pub cache_time: Option<i64>,
    pub time_zone: Option<String>,
    /// KairoX extension: split reads on or off for this query (see the
    /// `[cassandra] split_reads` setting). Results are the same either way.
    #[serde(default)]
    pub split_reads: Option<bool>,
}

#[derive(Deserialize)]
pub struct MetricQuery {
    pub name: String,
    #[serde(default)]
    pub tags: BTreeMap<String, TagValues>,
    #[serde(default)]
    pub group_by: Vec<GroupBy>,
    #[serde(default)]
    pub aggregators: Vec<AggregatorSpec>,
    /// KairoX extension: run the aggregators per series, then combine the
    /// series per time bucket (see [`across`]).
    pub across_series: Option<across::AcrossSpec>,
    pub limit: Option<usize>,
    pub order: Option<String>,
    /// KairoX extension: `[timestamp, value, quality]` triples (raw queries only).
    #[serde(default)]
    pub include_quality: bool,
    /// KairoX extension: `[timestamp, value, quality, server_timestamp]` (raw queries only).
    #[serde(default)]
    pub include_server_time: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum TagValues {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
pub struct GroupBy {
    pub name: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// `value`: a whole number; `time`: `{"value", "unit"}`.
    pub range_size: Option<J>,
    /// `time`.
    pub group_count: Option<J>,
    /// `bin`.
    pub bins: Option<Vec<J>>,
}

impl QueryRequest {
    /// The query writes data (`save_as`), so the caller needs write access.
    pub fn writes(&self) -> bool {
        self.metrics.iter().any(|m| m.aggregators.iter().any(|a| a.name == "save_as"))
    }
}

/// Most null markers `gaps` may add to one answer.
const MAX_GAP_MARKERS: i64 = 1_000_000;

/// A validated query.
struct Plan<'a> {
    start: i64,
    end: i64,
    metrics: Vec<MetricPlan<'a>>,
}

struct MetricPlan<'a> {
    query: &'a MetricQuery,
    filter: TagFilter,
    aggs: Vec<Aggregator>,
    groupers: Vec<Grouper>,
    /// `across_series`; empty: pool the points of a group, as KairosDB does.
    across: Vec<Across>,
}

fn filter_of(m: &MetricQuery) -> TagFilter {
    TagFilter {
        tags: m
            .tags
            .iter()
            .map(|(k, v)| {
                let vals = match v {
                    TagValues::One(s) => vec![s.clone()],
                    TagValues::Many(l) => l.clone(),
                };
                (k.clone(), vals)
            })
            .collect(),
    }
}

fn plan(req: &QueryRequest, now: i64, check_aggregators: bool) -> Result<Plan<'_>, QueryError> {
    let tz = time::parse_tz(req.time_zone.as_deref()).map_err(|e| QueryError::Invalid(vec![format!("query.{e}")]))?;
    let start = match (req.start_absolute, req.start_relative) {
        (Some(s), _) => s,
        (None, Some(r)) => time::relative(now, r, &tz),
        (None, None) => {
            return Err(QueryError::Invalid(vec!["query.start_time relative or absolute time must be set".into()]));
        }
    };
    let end = match (req.end_absolute, req.end_relative) {
        (Some(e), _) => e,
        (None, Some(r)) => time::relative(now, r, &tz),
        (None, None) => now,
    };
    // Far-out times (Long.MAX_VALUE as "until forever", for example) mean
    // the ends of the calendar.
    let clamp = |t: i64| t.clamp(kairox_core::time::MIN_TIME, kairox_core::time::MAX_TIME);
    let (start, end) = (clamp(start), clamp(end));
    if end < start {
        return Err(QueryError::Invalid(vec!["query.end_time must be greater than or equal to the start time".into()]));
    }
    if req.metrics.is_empty() {
        return Err(QueryError::Invalid(vec!["query.metric[] must have a size of at least 1".into()]));
    }

    let mut errors = Vec::new();
    let mut metrics = Vec::new();
    for (i, m) in req.metrics.iter().enumerate() {
        if m.name.is_empty() {
            errors.push(format!("query.metric[{i}].name may not be empty."));
        }
        let mut aggs = Vec::new();
        let mut groupers = Vec::new();
        let mut across = Vec::new();
        if check_aggregators {
            for (j, a) in m.aggregators.iter().enumerate() {
                match Aggregator::parse(a, &tz) {
                    Ok(a) if a.marker_estimate(start, end) > MAX_GAP_MARKERS => errors.push(format!(
                        "query.metric[{i}].aggregators[{j}] gaps would add more than {MAX_GAP_MARKERS} null points; use a larger sampling"
                    )),
                    Ok(Aggregator::SaveAs(s))
                        if !s.add_saved_from
                            && s.tags.is_empty()
                            && m.across_series.is_none()
                            && !m.group_by.iter().any(|g| g.name == "tag") =>
                    {
                        errors.push(format!(
                            "query.metric[{i}].aggregators[{j}] save_as needs at least one tag: keep add_saved_from, set tags or group by tag"
                        ))
                    }
                    Ok(a) => aggs.push(a),
                    Err(e) => errors.push(format!("query.metric[{i}].aggregators[{j}] {e}")),
                }
            }
            // With a refused aggregator the chain is incomplete: report that one only.
            if let Some(spec) = m.across_series.as_ref().filter(|_| aggs.len() == m.aggregators.len()) {
                match across::prepare(spec, &mut aggs) {
                    Ok(a) => across = a,
                    Err(e) => errors.push(format!("query.metric[{i}].across_series {e}")),
                }
            }
            for (j, g) in m.group_by.iter().enumerate() {
                match Grouper::parse(g, start) {
                    Ok(Some(gr)) => groupers.push(gr),
                    Ok(None) => {}
                    Err(e) => errors.push(format!("query.metric[{i}].group_by[{j}].{e}")),
                }
            }
            if m.include_quality && !m.aggregators.is_empty() {
                errors.push(format!(
                    "query.metric[{i}].include_quality needs a query without aggregators (aggregates leave out bad values)"
                ));
            }
            if m.include_server_time && !m.aggregators.is_empty() {
                errors.push(format!("query.metric[{i}].include_server_time needs a query without aggregators"));
            }
            if let Some(o) = m.order.as_deref().filter(|o| *o != "asc" && *o != "desc") {
                errors.push(format!("query.metric[{i}].order must be 'asc' or 'desc', not '{o}'"));
            }
        }
        metrics.push(MetricPlan { query: m, filter: filter_of(m), aggs, groupers, across });
    }
    if !errors.is_empty() {
        return Err(QueryError::Invalid(errors));
    }
    Ok(Plan { start, end, metrics })
}

/// Run a query. `now` is the current time in ms (passed in for testability).
pub async fn execute<S: Storage + ?Sized>(store: &S, req: QueryRequest, now: i64) -> Result<J, QueryError> {
    execute_with(store, req, now, QueryEnv::default()).await
}

/// Node services a query may use.
#[derive(Default, Clone, Copy)]
pub struct QueryEnv<'a> {
    /// The query cache, for queries that set `cache_time`.
    pub cache: Option<&'a cache::QueryCache>,
    /// Most points the query may read (per-caller limit); it stops with
    /// [`QueryError::TooManyPoints`] once its reads pass this.
    pub max_points: Option<u64>,
    /// Decode on every core; otherwise the query uses one at a time.
    pub all_cores: bool,
    /// Stop with [`QueryError::Long`] once a query that aggregates while it
    /// reads passes this many points.
    pub long_after: Option<u64>,
    /// Collect what `save_as` would write instead of writing it.
    pub saves: Option<&'a std::sync::Mutex<Vec<WriteBatch>>>,
}

/// Metrics of one query read at once. Each runs its own series reads side
/// by side, so this bounds what one large query asks of the storage at once.
pub const METRICS_AT_ONCE: usize = 16;

/// Series of one metric read at once when points are folded as they arrive.
const SERIES_AT_ONCE: usize = 64;

/// How the metrics of one query read their points.
struct Read<'a> {
    opts: ScanOptions,
    /// Cache, `range` part of the key, `cache_time` in ms.
    cache: Option<(&'a cache::QueryCache, String, i64)>,
    now: i64,
    /// Points read so far by every metric of the query, and the limit.
    read_points: std::sync::atomic::AtomicU64,
    max_points: Option<u64>,
    long_after: Option<u64>,
    saves: Option<&'a std::sync::Mutex<Vec<WriteBatch>>>,
}

/// [`execute`] with node services.
pub async fn execute_with<S: Storage + ?Sized>(
    store: &S,
    req: QueryRequest,
    now: i64,
    env: QueryEnv<'_>,
) -> Result<J, QueryError> {
    let p = plan(&req, now, true)?;
    let read = Read {
        opts: ScanOptions { split_reads: req.split_reads },
        cache: match (env.cache, req.cache_time) {
            (Some(c), Some(secs)) => Some((c, range_key(&req), secs.max(0).saturating_mul(1000))),
            _ => None,
        },
        now,
        read_points: Default::default(),
        max_points: env.max_points,
        long_after: env.long_after,
        saves: env.saves,
    };
    // The metrics of one query are independent: read them side by side, as
    // KairosDB does, at most METRICS_AT_ONCE at a time, answers in order.
    // (Futures collected first: a stream with a borrowing closure in it is
    // not provably Send, which spawned callers such as roll-ups need.)
    let reads: Vec<_> = p.metrics.iter().map(|m| run_metric(store, m, p.start, p.end, &read)).collect();
    let run = futures::stream::iter(reads).buffered(METRICS_AT_ONCE).try_collect();
    let queries: Vec<J> = kairox_storage::cores::scope(env.all_cores, run).await?;
    Ok(object([("queries", J::Array(queries))]))
}

/// The time range as written in the query (cache key part).
fn range_key(req: &QueryRequest) -> String {
    format!(
        "{:?}|{:?}|{:?}|{:?}|{:?}",
        req.start_absolute, req.start_relative, req.end_absolute, req.end_relative, req.time_zone
    )
}

/// `POST /api/v1/datapoints/query/tags`: the tags of matching series, one
/// result per metric, without values.
pub async fn query_tags<S: Storage + ?Sized>(store: &S, req: QueryRequest, now: i64) -> Result<J, QueryError> {
    let p = plan(&req, now, false)?;
    let mut queries = Vec::new();
    for MetricPlan { query: m, filter, .. } in &p.metrics {
        let mut tags: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for t in store.series(&m.name, filter, p.start, p.end).await? {
            for (k, v) in t {
                tags.entry(k).or_default().insert(v);
            }
        }
        let tags: Map<String, J> = tags.into_iter().map(|(k, v)| (k, json!(v))).collect();
        queries.push(json!({"results": [{"name": m.name, "tags": tags, "values": []}]}));
    }
    Ok(json!({ "queries": queries }))
}

/// `POST /api/v1/datapoints/delete`: delete the points the query matches.
/// Aggregators, group_by and limit are ignored, as in KairosDB.
pub async fn delete<S: Storage + ?Sized>(store: &S, req: QueryRequest, now: i64) -> Result<(), QueryError> {
    delete_with(store, req, now, QueryEnv::default()).await
}

/// [`delete`]; also drops the cached reads of the metrics it touches.
pub async fn delete_with<S: Storage + ?Sized>(
    store: &S,
    req: QueryRequest,
    now: i64,
    env: QueryEnv<'_>,
) -> Result<(), QueryError> {
    let p = plan(&req, now, false)?;
    for MetricPlan { query: m, filter, .. } in &p.metrics {
        store.delete_range(&m.name, p.start, p.end, filter).await?;
        if let Some(c) = env.cache {
            c.invalidate(&m.name);
        }
    }
    Ok(())
}

impl Read<'_> {
    /// Count points read against the query's limit.
    fn count(&self, n: u64) -> Result<(), QueryError> {
        let before = self.read_points.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
        match self.max_points {
            Some(max) if before + n > max => Err(QueryError::TooManyPoints(max)),
            _ => Ok(()),
        }
    }

    /// [`Read::count`] for points aggregated as they arrive, where a long
    /// query can still stop cheaply.
    fn count_streamed(&self, n: u64) -> Result<(), QueryError> {
        self.count(n)?;
        let read = self.read_points.load(std::sync::atomic::Ordering::Relaxed);
        if self.long_after.is_some_and(|max| read > max) { Err(QueryError::Long) } else { Ok(()) }
    }
}

/// What the aggregators left of a group's series.
struct FoldedGroup {
    key: BTreeMap<String, String>,
    tags: BTreeMap<String, BTreeSet<String>>,
    points: u64,
    series: Vec<Vec<(i64, Value)>>,
}

type FoldedGroups = BTreeMap<Vec<Option<String>>, FoldedGroup>;

/// Run the aggregators of `plan` while its points are read (see [`fold`]).
/// `None`: this query, or this storage, needs the points collected first.
async fn fold_metric<S: Storage + ?Sized>(
    store: &S,
    plan: &MetricPlan<'_>,
    group_tags: &[String],
    start: i64,
    end: i64,
    read: &Read<'_>,
) -> Result<Option<FoldedGroups>, QueryError> {
    let MetricPlan { query: m, filter, aggs, groupers, across } = plan;
    let cached = matches!(read.cache, Some((_, _, max_age)) if max_age > 0);
    // Without across_series the limit counts points before aggregation.
    let limited = m.limit.is_some() && across.is_empty();
    let Some((first, rest)) = aggs.split_first() else { return Ok(None) };
    if cached || limited || !groupers.is_empty() || !matches!(first, Aggregator::Range { .. }) {
        return Ok(None);
    }
    let streams = match store.scan_stream(&m.name, start, end, filter, read.opts).await {
        Ok(Some(s)) => s,
        // Storage is down: `scan_with` knows how to answer partially.
        Ok(None) | Err(kairox_core::Error::Unavailable(_)) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let key_of = |tags: &Tags| -> Vec<Option<String>> { group_tags.iter().map(|g| tags.get(g).cloned()).collect() };
    if across.is_empty() {
        let keys: BTreeSet<_> = streams.iter().map(|s| key_of(&s.tags)).collect();
        if keys.len() < streams.len() {
            return Ok(None); // several series pooled in one group
        }
    }
    let counted = std::sync::atomic::AtomicU64::new(0);
    let counted = &counted;
    // It is all read again, and counted again.
    let uncount = || {
        let n = counted.load(std::sync::atomic::Ordering::Relaxed);
        read.read_points.fetch_sub(n, std::sync::atomic::Ordering::Relaxed);
    };
    // A series with several types has several results ([`types`]).
    let mixed = std::sync::atomic::AtomicBool::new(false);
    let mixed = &mixed;
    let reads: Vec<_> = streams
        .into_iter()
        .map(|mut s| async move {
            let Some(mut f) = Fold::new(first, start) else { return Ok(None) };
            while let Some(chunks) = s.chunks.next().await {
                if mixed.load(std::sync::atomic::Ordering::Relaxed) {
                    return Ok(None);
                }
                let had = f.read;
                chunks?.into_iter().for_each(|c| f.push(c));
                counted.fetch_add(f.read - had, std::sync::atomic::Ordering::Relaxed);
                read.count_streamed(f.read - had)?;
                if f.types.several() {
                    mixed.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }
            let types = f.types;
            let points = f.read;
            let mut values = f.finish();
            if across.is_empty() {
                return Ok(Some((s.tags, points, types, values)));
            }
            for a in rest {
                values = a.apply(&values, start, end);
            }
            Ok::<_, QueryError>(Some((s.tags, points, types, values)))
        })
        .collect();
    let folded: Vec<_> = match futures::stream::iter(reads).buffered(SERIES_AT_ONCE).try_collect().await {
        Ok(f) => f,
        Err(QueryError::Storage(kairox_core::Error::Unavailable(_))) => {
            uncount();
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    // Series of one group may differ too.
    let mut group_types: BTreeMap<Vec<Option<String>>, types::Types> = BTreeMap::new();
    for (tags, _, t, _) in folded.iter().flatten() {
        let g = group_types.entry(key_of(tags)).or_default();
        *g = g.union(*t);
    }
    if mixed.load(std::sync::atomic::Ordering::Relaxed) || group_types.values().any(|t| t.several()) {
        uncount();
        return Ok(None);
    }
    if let Some((c, range, _)) = &read.cache {
        c.remove(&cache::CacheKey { metric: m.name.clone(), range: range.clone(), filter: filter.clone() });
    }
    let mut groups = FoldedGroups::new();
    for (tags, points, _, values) in folded.into_iter().flatten().filter(|f| f.1 > 0) {
        let g = match groups.entry(key_of(&tags)) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => e.insert(FoldedGroup {
                key: group_tags.iter().filter_map(|k| tags.get(k).map(|v| (k.clone(), v.clone()))).collect(),
                tags: BTreeMap::new(),
                points: 0,
                series: Vec::new(),
            }),
        };
        for (k, v) in tags {
            g.tags.entry(k).or_default().insert(v);
        }
        g.points += points;
        g.series.push(values);
    }
    Ok(Some(groups))
}

struct Group {
    key: BTreeMap<String, String>,
    tags: BTreeMap<String, BTreeSet<String>>,
    /// (timestamp, series rank, value). Points with equal timestamps keep
    /// series (tag) order; KairosDB leaves that order undefined (heap merge).
    points: Vec<group::Pt>,
    series: usize,
}

async fn run_metric<S: Storage + ?Sized>(
    store: &S,
    plan: &MetricPlan<'_>,
    start: i64,
    end: i64,
    read: &Read<'_>,
) -> Result<J, QueryError> {
    let MetricPlan { query: m, filter, aggs, groupers, across } = plan;
    let group_tags: Vec<String> =
        m.group_by.iter().filter(|g| g.name == "tag").flat_map(|g| g.tags.iter().cloned()).collect();

    let mut answers = Answers::new(plan);
    let desc = answers.desc;
    let mut sample_size = 0usize;
    if let Some(groups) = fold_metric(store, plan, &group_tags, start, end, read).await? {
        for g in groups.into_values() {
            sample_size += g.points as usize;
            let tags = tags_json(&g.tags);
            let group_by = group_by_tail(&group_tags, &g.key);
            if across.is_empty() {
                // One series per group; its first aggregator has run.
                for values in g.series {
                    let values = run_chain(m, &aggs[1..], &g.key, values, &[], start, end, &mut answers.saves);
                    answers.values(&tags, group_by.clone(), rendered(values, desc));
                }
            } else {
                answers.combined(&g.key, &tags, group_by, Combined::of(g.series.into_iter()), true);
            }
        }
        return answers.finish(store, sample_size, read.saves).await;
    }

    let mut groups: BTreeMap<Vec<Option<String>>, Group> = BTreeMap::new();
    let data: Arc<Vec<SeriesData>> = match &read.cache {
        Some((c, range, max_age)) => {
            let key = cache::CacheKey { metric: m.name.clone(), range: range.clone(), filter: filter.clone() };
            match c.get(&key, read.now, *max_age) {
                Some(d) => d,
                None => {
                    let d = Arc::new(store.scan_with(&m.name, start, end, filter, read.opts).await?);
                    // A partial answer (storage down) must not be served to later queries.
                    if !kairox_storage::partial::marked() {
                        c.put(key, read.now, d.clone());
                    }
                    d
                }
            }
        }
        None => Arc::new(store.scan_with(&m.name, start, end, filter, read.opts).await?),
    };
    if read.max_points.is_some() {
        read.count(data.iter().map(|sd| sd.points.len() as u64).sum())?;
    }
    for sd in data.iter() {
        let tags = &sd.tags;
        let key: Vec<Option<String>> = group_tags.iter().map(|g| tags.get(g).cloned()).collect();
        let g = groups.entry(key).or_insert_with(|| Group {
            key: group_tags.iter().filter_map(|k| tags.get(k).map(|v| (k.clone(), v.clone()))).collect(),
            tags: BTreeMap::new(),
            points: Vec::new(),
            series: 0,
        });
        for (k, v) in tags {
            g.tags.entry(k.clone()).or_default().insert(v.clone());
        }
        let rank = g.series;
        g.series += 1;
        g.points.extend(sd.points.iter().map(|p| (p.ts, rank, p.value.clone(), p.quality, p.server_ts)));
    }

    for (_, mut g) in groups {
        g.points.sort_unstable_by_key(|p| (p.0, p.1));
        let mut points = std::mem::take(&mut g.points);
        // With across_series the limit counts combined values, not points read.
        if let Some(limit) = m.limit.filter(|_| across.is_empty()) {
            if desc {
                let n = points.len();
                points.drain(..n.saturating_sub(limit));
            } else {
                points.truncate(limit);
            }
        }
        // KairosDB counts the points read after the limit.
        sample_size += points.len();
        // Time, value and bin groups split the tag group's points; they
        // come in the order of their first point, as in KairosDB. Each
        // keeps the tag group's tags.
        let tags = tags_json(&g.tags);
        for (sub_key, points) in group::split(groupers, points) {
            let mut group_by: Vec<J> = groupers.iter().zip(&sub_key).map(|(gr, k)| gr.describe(*k)).collect();
            group_by.extend(group_by_tail(&group_tags, &g.key));
            let mut present = types::Types::default();
            for p in points.iter().filter(|p| aggs.is_empty() || p.3 != Quality::Bad) {
                present.add(&p.2);
            }
            let results = types::results(aggs, present);
            if !across.is_empty() {
                for (i, of) in results.into_iter().enumerate() {
                    let c = Combined::new(aggs, &points, of, start, end);
                    answers.combined(&g.key, &tags, group_by.clone(), c, i == 0);
                }
                continue;
            }
            if aggs.is_empty() {
                for values in plain(m, points, &results, desc) {
                    answers.values(&tags, group_by.clone(), values);
                }
                continue;
            }
            for (i, (values, breaks)) in inputs(m, points, &results).into_iter().enumerate() {
                // `save_as` keeps one value per time, so only the first
                // type's result (the numbers, when there are any) is saved.
                let mut dropped = Vec::new();
                let saves = if i == 0 { &mut answers.saves } else { &mut dropped };
                let values = run_chain(m, aggs, &g.key, values, &breaks, start, end, saves);
                answers.values(&tags, group_by.clone(), rendered(values, desc));
            }
        }
    }
    answers.finish(store, sample_size, read.saves).await
}

/// The results of one metric as they are made.
struct Answers<'a> {
    plan: &'a MetricPlan<'a>,
    desc: bool,
    results: Vec<J>,
    saves: Vec<WriteBatch>,
}

impl<'a> Answers<'a> {
    fn new(plan: &'a MetricPlan<'a>) -> Self {
        let desc = plan.query.order.as_deref() == Some("desc");
        Answers { plan, desc, results: Vec::new(), saves: Vec::new() }
    }

    /// One result per `across_series` aggregator. `save_as`: write what a
    /// `save_as` aggregator asks for.
    fn combined(
        &mut self,
        key: &BTreeMap<String, String>,
        tags: &Map<String, J>,
        group_by: Vec<J>,
        mut c: Combined,
        save_as: bool,
    ) {
        let MetricPlan { query: m, aggs, across, .. } = self.plan;
        if let Some(limit) = m.limit {
            c.limit(limit, self.desc);
        }
        let mut counts = c.series_count();
        if self.desc {
            counts.reverse();
        }
        for a in across {
            let values = c.values(*a);
            for agg in aggs.iter().filter(|_| save_as) {
                save(m, agg, key, Some(*a), &values, &mut self.saves);
            }
            self.results.push(object([
                ("name", J::String(m.name.clone())),
                ("group_by", J::Array(group_by.clone())),
                ("tags", J::Object(tags.clone())),
                ("across_series", json!({"aggregator": a.name(), "series": c.series, "series_count": counts})),
                ("values", J::Array(rendered(values, self.desc))),
            ]));
        }
    }

    fn values(&mut self, tags: &Map<String, J>, group_by: Vec<J>, values: Vec<J>) {
        // Built by moving, not with json!: json! copies every value array it is given.
        self.results.push(object([
            ("name", J::String(self.plan.query.name.clone())),
            ("group_by", J::Array(group_by)),
            ("tags", J::Object(tags.clone())),
            ("values", J::Array(values)),
        ]));
    }

    async fn finish<S: Storage + ?Sized>(
        mut self,
        store: &S,
        sample_size: usize,
        saves: Option<&std::sync::Mutex<Vec<WriteBatch>>>,
    ) -> Result<J, QueryError> {
        if self.results.is_empty() && self.plan.groupers.is_empty() {
            // KairosDB returns one empty result for an unknown or empty metric,
            // and none at all when a time, value or bin grouper has nothing to split.
            self.results.push(json!({
                "name": self.plan.query.name,
                "tags": {},
                "values": [],
            }));
        }
        if let Some(saves) = saves {
            saves.lock().unwrap_or_else(|e| e.into_inner()).append(&mut self.saves);
        } else if !self.saves.is_empty() {
            store.write(self.saves).await?;
        }
        Ok(object([("sample_size", J::from(sample_size)), ("results", J::Array(self.results))]))
    }
}

/// The `group_by` entries every answer ends with: the group's tags, the type.
fn group_by_tail(group_tags: &[String], key: &BTreeMap<String, String>) -> Vec<J> {
    let mut out = Vec::new();
    if !group_tags.is_empty() {
        out.push(json!({"name": "tag", "tags": group_tags, "group": key}));
    }
    out.push(json!({"name": "type", "type": "number"}));
    out
}

fn tags_json(tags: &BTreeMap<String, BTreeSet<String>>) -> Map<String, J> {
    tags.iter().map(|(k, v)| (k.clone(), json!(v))).collect()
}

/// A JSON object from owned values (no copies, unlike `json!`).
fn object<const N: usize>(fields: [(&str, J); N]) -> J {
    J::Object(fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

/// One group's points as they were stored, per result.
fn plain(m: &MetricQuery, points: Vec<group::Pt>, results: &[types::Types], desc: bool) -> Vec<Vec<J>> {
    let mut out: Vec<Vec<J>> = vec![Vec::new(); results.len()];
    if let [all] = &mut out[..] {
        all.reserve(points.len());
    }
    for (t, _, v, q, st) in points {
        let Some(i) = results.iter().position(|r| r.has(&v)) else { continue };
        out[i].push(if m.include_server_time {
            json!([t, v, q.as_str(), st])
        } else if m.include_quality {
            json!([t, v, q.as_str()])
        } else {
            json!([t, v])
        });
    }
    if desc {
        out.iter_mut().for_each(|o| o.reverse());
    }
    out
}

/// What the aggregator chain works on for one result: the good values, and
/// the times of bad ones.
type Input = (Vec<(i64, Value)>, Vec<i64>);

/// One group's points split into the input of each result.
fn inputs(m: &MetricQuery, points: Vec<group::Pt>, results: &[types::Types]) -> Vec<Input> {
    // Where several series share a group, or a grouper split the points, a bad
    // value does not mean that nothing is known at that time.
    let one_series = m.group_by.iter().all(|g| g.name == "tag") && points.windows(2).all(|w| w[0].1 == w[1].1);
    let mut breaks = Vec::new();
    let mut values: Vec<Vec<(i64, Value)>> = vec![Vec::new(); results.len()];
    if let [all] = &mut values[..] {
        all.reserve(points.len());
    }
    for (t, _, v, quality, _) in points {
        if quality != Quality::Bad {
            if let Some(i) = results.iter().position(|r| r.has(&v)) {
                values[i].push((t, v));
            }
        } else if one_series {
            breaks.push(t);
        }
    }
    values.into_iter().map(|v| (v, breaks.clone())).collect()
}

/// Run `aggs` in order ([`agg::run`]), collecting `save_as` writes.
#[allow(clippy::too_many_arguments)]
fn run_chain(
    m: &MetricQuery,
    aggs: &[Aggregator],
    group_key: &BTreeMap<String, String>,
    values: Vec<(i64, Value)>,
    breaks: &[i64],
    start: i64,
    end: i64,
    saves: &mut Vec<WriteBatch>,
) -> Vec<(i64, Value)> {
    agg::run(aggs, values, breaks, start, end, |a, values| save(m, a, group_key, None, values, saves))
}

/// `[timestamp, value]` pairs in the order asked for.
fn rendered(mut values: Vec<(i64, Value)>, desc: bool) -> Vec<J> {
    if desc {
        values.reverse();
    }
    values.into_iter().map(|(t, v)| json!([t, v])).collect()
}

/// Collect the write of a `save_as` aggregator; the others write nothing.
/// Combined results are told apart by a tag naming their aggregator.
fn save(
    m: &MetricQuery,
    agg: &Aggregator,
    group_key: &BTreeMap<String, String>,
    across: Option<Across>,
    values: &[(i64, Value)],
    saves: &mut Vec<WriteBatch>,
) {
    let Aggregator::SaveAs(s) = agg else { return };
    let mut tags: Tags = group_key.clone();
    tags.extend(s.tags.iter().map(|(k, v)| (k.clone(), v.clone())));
    if s.add_saved_from {
        tags.insert("saved_from".into(), m.name.clone());
    }
    if let Some(a) = across {
        tags.insert(across::TAG.into(), a.name().into());
    }
    let points: Vec<Point> = values.iter().filter(|p| !is_gap(&p.1)).map(|(t, v)| Point::new(*t, v.clone())).collect();
    if !points.is_empty() {
        saves.push(WriteBatch { name: s.metric.clone(), tags, points });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairox_core::{Point, Value, WriteBatch};
    use kairox_storage::PointStore;
    use kairox_storage::memory::MemoryStore;

    #[tokio::test]
    async fn max_points_stops_a_query() {
        let s = MemoryStore::new();
        for name in ["a", "b"] {
            let points = (0..60).map(|t| Point::new(t, Value::Long(t))).collect();
            s.write(vec![WriteBatch { name: name.into(), tags: [("h".to_string(), "x".to_string())].into(), points }])
                .await
                .unwrap();
        }
        let q = || -> QueryRequest {
            serde_json::from_value(json!({"start_absolute": 0, "metrics": [{"name": "a"}, {"name": "b"}]})).unwrap()
        };
        let env = |n| QueryEnv { cache: None, max_points: Some(n), ..Default::default() };
        assert!(execute_with(&s, q(), 1000, env(120)).await.is_ok());
        // Both metrics together pass the limit, though each alone does not.
        assert!(matches!(execute_with(&s, q(), 1000, env(100)).await, Err(QueryError::TooManyPoints(100))));
    }

    #[tokio::test]
    async fn a_long_query_stops_and_answers_the_same_when_run_again() {
        let s = MemoryStore::new();
        let points = (0..600).map(|t| Point::new(t, Value::Long(t))).collect();
        let tags = [("h".to_string(), "x".to_string())].into();
        s.write(vec![WriteBatch { name: "a".into(), tags, points }]).await.unwrap();
        let q = || -> QueryRequest {
            serde_json::from_value(json!({"start_absolute": 0, "metrics": [{"name": "a", "aggregators": [
                {"name": "avg", "sampling": {"value": 100, "unit": "milliseconds"}}
            ]}]}))
            .unwrap()
        };
        let env = |long_after, all_cores| QueryEnv { long_after, all_cores, ..Default::default() };
        assert!(matches!(execute_with(&s, q(), 1000, env(Some(599), true)).await, Err(QueryError::Long)));
        let gentle = execute_with(&s, q(), 1000, env(None, false)).await.unwrap();
        assert_eq!(execute_with(&s, q(), 1000, env(Some(600), true)).await.unwrap(), gentle);
        assert_eq!(execute_with(&s, q(), 1000, env(None, true)).await.unwrap(), gentle);
    }
}
