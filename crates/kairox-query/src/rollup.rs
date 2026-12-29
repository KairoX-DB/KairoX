//! Rollups (KairosDB's roll-up tasks): queries run on a timer whose
//! results are written to another metric, usually to keep a cheap,
//! long-lived summary of raw data.
//!
//! A task is the JSON KairosDB 1.3 takes on `POST /api/v1/rollups`:
//!
//! ```json
//! {"name": "hourly", "execution_interval": {"value": 1, "unit": "hours"},
//!  "rollups": [{"save_as": "cpu.1h", "query": {"start_relative": {"value": 1, "unit": "days"},
//!     "metrics": [{"name": "cpu", "group_by": [{"name": "tag", "tags": ["host"]}],
//!                  "aggregators": [{"name": "avg", "sampling": {"value": 1, "unit": "hours"}}]}]}}]}
//! ```
//!
//! Each run reads from the start of the bucket that was still open at the
//! previous run (the bucket holding the query's start on the first run) up
//! to now, and writes the result with a `save_as` aggregator, so the open
//! bucket is rewritten until it closes. To make that rewrite land on the
//! same timestamps, range aggregators are stamped with their bucket start
//! unless they ask for the bucket end.
//!
//! With `"recalculate_late": true` (KairoX extension, off by default) the
//! periods that got readings, corrections or deletes after they closed are
//! calculated again ([`recalculate`]), from the notes the storage keeps
//! ([`kairox_storage::late`]). Every value then depends only on the readings
//! of its own period, however it came to be calculated; aggregators that
//! look at neighbouring readings (`twa`, `diff`, ...) also see the period
//! before it. Values whose readings are gone are removed.

use crate::agg::{Aggregator, RANGE};
use crate::time::{Buckets, CalUnit, Step, Tz, floor_to};
use crate::{QueryEnv, QueryError, QueryRequest, execute_with, plan};
use kairox_core::{RelTime, Tags, Value, WriteBatch};
use kairox_storage::{Storage, TagFilter, late};
use serde_json::{Map, Value as J, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

const DAY: i64 = 86_400_000;

/// A validated task.
pub struct Task {
    pub name: String,
    pub interval_ms: i64,
}

/// Whether the task calculates periods again after late values.
pub fn recalculates(body: &J) -> bool {
    body.get("recalculate_late") == Some(&J::Bool(true))
}

/// Check a task the way KairosDB does, with its error texts. `now` is used
/// to validate the queries' times.
pub fn validate(body: &J, now: i64) -> Result<Task, Vec<String>> {
    let Some(o) = body.as_object() else {
        return Err(vec!["a roll-up task must be a JSON object".into()]);
    };
    let mut errors = Vec::new();
    let name = o.get("name").and_then(J::as_str).map(str::trim).unwrap_or_default();
    if name.is_empty() {
        errors.push("name may not be null".into());
    }
    let interval = match o.get("execution_interval") {
        None | Some(J::Null) => {
            errors.push("executionInterval may not be null".into());
            0
        }
        Some(v) => match serde_json::from_value::<RelTime>(v.clone()) {
            Ok(r) if r.value >= 1 => r.millis(),
            Ok(_) => {
                errors.push("executionInterval.value must be greater than or equal to 1".into());
                0
            }
            Err(e) => {
                errors.push(format!("executionInterval {e}"));
                0
            }
        },
    };
    let empty = Vec::new();
    let rollups = match o.get("rollups") {
        None | Some(J::Null) => &empty,
        Some(J::Array(a)) => a,
        Some(_) => {
            errors.push("rollups must be an array".into());
            &empty
        }
    };
    if body.get("recalculate_late").is_some_and(|v| !v.is_boolean() && !v.is_null()) {
        errors.push("recalculate_late must be true or false".into());
    }
    for (i, r) in rollups.iter().enumerate() {
        if r.get("save_as").and_then(J::as_str).is_none_or(|s| s.trim().is_empty()) {
            errors.push(format!("rollup[{i}].saveAs may not be null"));
        }
        let Some(q) = r.get("query").filter(|q| !q.is_null()) else {
            errors.push(format!("rollup[{i}].query may not be null"));
            continue;
        };
        let req: QueryRequest = match serde_json::from_value(q.clone()) {
            Ok(r) => r,
            Err(e) => {
                errors.push(format!("rollup[{i}].query {e}"));
                continue;
            }
        };
        for (j, m) in req.metrics.iter().enumerate() {
            if !m.aggregators.iter().any(|a| RANGE.contains(&a.name.as_str())) {
                errors.push(format!(
                    "rollup[{i}].query[{j}].aggregator At least one aggregator must be a range aggregator"
                ));
            }
            if m.aggregators.iter().any(|a| a.name == "save_as") {
                errors.push(format!("rollup[{i}].query[{j}].aggregator save_as is added by the roll-up; remove it"));
            }
        }
        match plan(&req, now, true) {
            Err(QueryError::Invalid(e)) => errors.extend(e.into_iter().map(|e| format!("rollup[{i}].{e}"))),
            Ok(p) if recalculates(body) => {
                let aggs = p.metrics.iter().map(|m| m.aggs.as_slice());
                let save_as = r.get("save_as").and_then(J::as_str).unwrap_or_default().trim();
                let periods = Periods::of(aggs);
                let alone = p.metrics.iter().flat_map(|m| &m.aggs).all(stays_in_bucket);
                let long_enough = || match periods.at(now) {
                    (s, e) if !alone && e - s < 60_000 => {
                        Err("needs a sampling of at least 1 minute with twa and other aggregators that look at \
                             neighbouring values"
                            .to_string())
                    }
                    _ => Ok(()),
                };
                if let Err(e) = periods.steady().and_then(|()| long_enough()).and_then(|()| repeatable(&req, save_as)) {
                    errors.push(format!("rollup[{i}] recalculate_late {e}"));
                }
            }
            _ => {}
        }
    }
    if recalculates(body)
        && let Some((name, _)) = shared_target(body, body)
    {
        errors.push(format!(
            "recalculate_late needs a save_as of its own for each roll-up of a metric, not '{name}' twice"
        ));
    }
    if errors.is_empty() { Ok(Task { name: name.to_string(), interval_ms: interval }) } else { Err(errors) }
}

/// What one roll-up of a task did.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// The first metric of the roll-up's query.
    pub metric: String,
    pub save_as: String,
    /// Points written.
    pub points: usize,
    pub error: Option<String>,
}

/// The metrics (`save_as`, source) both tasks write from the same source;
/// with a task and itself, those it writes twice.
pub fn shared_target(a: &J, b: &J) -> Option<(String, String)> {
    let same = std::ptr::eq(a, b);
    let targets = |t: &J| -> Vec<(usize, String, String)> {
        let mut out = Vec::new();
        for (i, r) in t["rollups"].as_array().into_iter().flatten().enumerate() {
            let save_as = r["save_as"].as_str().unwrap_or_default().trim();
            for m in r["query"]["metrics"].as_array().into_iter().flatten() {
                out.push((i, save_as.to_string(), m["name"].as_str().unwrap_or_default().to_string()));
            }
        }
        out
    };
    let theirs = targets(b);
    targets(a)
        .into_iter()
        .find(|(i, s, m)| theirs.iter().any(|(j, s2, m2)| s == s2 && m == m2 && !(same && i == j)))
        .map(|(_, s, m)| (s, m))
}

/// Refuse what makes a value depend on more than its own period, or a task
/// that would react to its own results.
fn repeatable(req: &QueryRequest, save_as: &str) -> Result<(), String> {
    for m in &req.metrics {
        if m.name == save_as {
            return Err("needs a save_as that is not one of the metrics it reads".into());
        }
        if m.limit.is_some() {
            return Err("cannot be used with limit".into());
        }
        if m.group_by.iter().any(|g| g.name != "tag") {
            return Err("can group by tags only".into());
        }
        if m.aggregators.iter().any(|a| a.align_end_time) {
            return Err("cannot be used with align_end_time".into());
        }
    }
    Ok(())
}

/// The periods a roll-up's values stand for: the smallest stretches of time
/// that no bucket of its aggregators crosses.
#[derive(Clone)]
struct Periods(Vec<(Step, CalUnit, Tz)>);

impl Periods {
    fn of<'a>(chains: impl Iterator<Item = &'a [Aggregator]>) -> Periods {
        let mut out: Vec<(Step, CalUnit, Tz)> = Vec::new();
        for (step, anchor, tz) in chains.flatten().filter_map(Aggregator::buckets) {
            if !out.iter().any(|o| o.0 == *step && o.1 == anchor && o.2 == *tz) {
                out.push((step.clone(), anchor, tz.clone()));
            }
        }
        Periods(out)
    }

    /// `[start, end)` of the period holding `t`.
    fn at(&self, t: i64) -> (i64, i64) {
        let (mut s, mut e) = (t, t.saturating_add(1));
        // Buckets nest (hours in days) or, for odd mixes such as weeks and
        // months, never settle: stop then.
        for _ in 0..8 {
            let before = (s, e);
            for (step, anchor, tz) in &self.0 {
                let bucket = |t| Buckets::new(step.clone(), floor_to(*anchor, tz, t)).bucket(t);
                s = s.min(bucket(s).0);
                e = e.max(bucket(e - 1).1);
            }
            if (s, e) == before {
                break;
            }
        }
        (s, e)
    }

    /// The periods touched by `[start, end)`.
    fn around(&self, start: i64, end: i64) -> (i64, i64) {
        (self.at(start).0, self.at(end - 1).1)
    }

    /// Whether buckets start at the same times wherever a query starts.
    /// They are counted from the start of the query's day, week, month or
    /// year, so 5 hours or 2 days do not.
    fn steady(&self) -> Result<(), String> {
        let fits = self.0.iter().all(|(step, anchor, tz)| match step {
            Step::Calendar { n, .. } => *n == 1,
            Step::Fixed(w) if *anchor == CalUnit::Week => *w == 7 * DAY,
            // An hour or less fits a day of 23 or 25 hours too.
            Step::Fixed(w) => DAY % w == 0 && (1_800_000 % w == 0 || *w == 3_600_000 || even_days(tz)),
        });
        // Weeks cross months and years.
        let has = |u: CalUnit| self.0.iter().any(|(s, a, _)| *a == u && s.approx_ms() >= 7 * DAY);
        let nested = !(has(CalUnit::Week) && (has(CalUnit::Month) || has(CalUnit::Year)));
        let zones = self.0.windows(2).all(|w| w[0].2 == w[1].2);
        if fits && nested && zones {
            return Ok(());
        }
        Err("needs a sampling that divides a day evenly (such as 1 minute, 1, 2, 3, 4, 6, 8 or 12 hours) \
             or is 1 day, 1 week, 1 month or 1 year; where clocks change for summer time, at most 1 hour or \
             at least 1 day"
            .into())
    }
}

/// Whether every day of the zone has 24 hours (no summer time), in our time.
fn even_days(tz: &Tz) -> bool {
    static KNOWN: Mutex<BTreeMap<String, bool>> = Mutex::new(BTreeMap::new());
    let name = tz.name().to_string();
    if let Some(k) = KNOWN.lock().unwrap_or_else(|e| e.into_inner()).get(&name) {
        return *k;
    }
    // Months of 2000 to 2050: midnight is always the same time UTC.
    let first = floor_to(CalUnit::Day, tz, 946_684_800_000);
    let even = (1..600).all(|m| (floor_to(CalUnit::Day, tz, first + m * 30 * DAY) - first) % DAY == 0);
    KNOWN.lock().unwrap_or_else(|e| e.into_inner()).insert(name, even);
    even
}

/// Each output depends only on the points of its own bucket.
fn stays_in_bucket(a: &Aggregator) -> bool {
    matches!(
        a,
        Aggregator::Range { .. }
            | Aggregator::Div(_)
            | Aggregator::Scale(_)
            | Aggregator::Filter(..)
            | Aggregator::Score { .. }
            | Aggregator::SaveAs(_)
    )
}

/// The part of the storage's watch list a task needs: metric, index of the
/// roll-up, and the period that holds a timestamp. Empty unless the task
/// recalculates.
pub fn watches(body: &J, now: i64) -> Vec<(String, usize, late::PeriodOf)> {
    let mut out = Vec::new();
    if !recalculates(body) || validate(body, now).is_err() {
        return out;
    }
    for (i, r) in body["rollups"].as_array().into_iter().flatten().enumerate() {
        let Ok(req) = serde_json::from_value::<QueryRequest>(r["query"].clone()) else { continue };
        let Ok(p) = plan(&req, now, true) else { continue };
        let periods = Periods::of(p.metrics.iter().map(|m| m.aggs.as_slice()));
        let of: late::PeriodOf = Arc::new(move |t| periods.at(t));
        let names: std::collections::BTreeSet<&str> = req.metrics.iter().map(|m| m.name.as_str()).collect();
        out.extend(names.into_iter().map(|n| (n.to_string(), i, of.clone())));
    }
    out
}

/// Run every roll-up of a validated task. `since` is the `now` of the
/// previous run (`None` on the first).
pub async fn run<S: Storage + ?Sized>(store: &S, body: &J, since: Option<i64>, now: i64) -> Vec<Outcome> {
    let mut out = Vec::new();
    for r in body.get("rollups").and_then(J::as_array).into_iter().flatten() {
        let result = match Rollup::new(r, recalculates(body), now) {
            Ok(r) => r.run(store, since, now).await,
            Err(e) => Err(e),
        };
        out.push(outcome(r, result));
    }
    out
}

/// Calculate the periods touched by `ranges` (`[start, end)`) of roll-up
/// number `part` again.
pub async fn recalculate<S: Storage + ?Sized>(
    store: &S,
    body: &J,
    part: usize,
    ranges: &[(i64, i64)],
    now: i64,
) -> Option<Outcome> {
    let r = body.get("rollups")?.get(part)?;
    let result = match Rollup::new(r, true, now) {
        Ok(rollup) => rollup.recalculate(store, ranges, now).await,
        Err(e) => Err(e),
    };
    Some(outcome(r, result))
}

fn outcome(r: &J, result: Result<usize, QueryError>) -> Outcome {
    let (points, error) = match result {
        Ok(n) => (n, None),
        Err(QueryError::Invalid(e)) => (0, Some(e.join("; "))),
        Err(QueryError::Storage(e)) => (0, Some(e.to_string())),
        Err(QueryError::TooManyPoints(n)) => (0, Some(format!("read more than {n} points"))),
        // Only for queries with `long_after`, which roll-ups do not set.
        Err(QueryError::Long) => (0, Some("the query is too long".into())),
    };
    Outcome {
        metric: r.pointer("/query/metrics/0/name").and_then(J::as_str).unwrap_or_default().to_string(),
        save_as: r.get("save_as").and_then(J::as_str).unwrap_or_default().trim().to_string(),
        points,
        error,
    }
}

/// Look for data in ranges longer than this before reading them piece by piece.
const LONG: i64 = 60 * DAY;

/// One roll-up of a task, ready to calculate.
struct Rollup {
    /// The query without its times, with `save_as`.
    query: Map<String, J>,
    save_as: String,
    sources: Vec<(String, TagFilter)>,
    /// The query's own start.
    start: i64,
    periods: Periods,
    /// Buckets start at the same times wherever a query starts.
    steady: bool,
    /// Every value depends only on the readings of its period.
    alone: bool,
    late: bool,
}

impl Rollup {
    fn new(r: &J, late: bool, now: i64) -> Result<Rollup, QueryError> {
        let invalid = |e: String| QueryError::Invalid(vec![e]);
        let save_as = r.get("save_as").and_then(J::as_str).unwrap_or_default().trim().to_string();
        let mut query = r.get("query").cloned().unwrap_or(J::Null);
        let req: QueryRequest = serde_json::from_value(query.clone()).map_err(|e| invalid(e.to_string()))?;
        let p = plan(&req, now, true)?;
        let periods = Periods::of(p.metrics.iter().map(|m| m.aggs.as_slice()));
        let alone = p
            .metrics
            .iter()
            .all(|m| m.aggs.iter().all(stays_in_bucket) && m.groupers.is_empty() && m.query.limit.is_none());
        let sources = p.metrics.iter().map(|m| (m.query.name.clone(), m.filter.clone())).collect();
        let (steady, start) = (periods.steady().is_ok(), p.start);
        let o = query.as_object_mut().ok_or_else(|| invalid("the query must be an object".into()))?;
        for k in ["start_relative", "end_relative"] {
            o.remove(k);
        }
        for m in o.get_mut("metrics").and_then(J::as_array_mut).into_iter().flatten() {
            let Some(aggs) = m.get_mut("aggregators").and_then(J::as_array_mut) else { continue };
            for a in aggs.iter_mut() {
                let range = a.get("name").and_then(J::as_str).is_some_and(|n| RANGE.contains(&n));
                if range && a.get("align_end_time") != Some(&J::Bool(true)) {
                    a["align_start_time"] = J::Bool(true);
                }
            }
            aggs.push(json!({"name": "save_as", "metric_name": save_as}));
        }
        let query = std::mem::take(o);
        Ok(Rollup { query, save_as, sources, start, periods, steady, alone, late })
    }

    async fn run<S: Storage + ?Sized>(&self, store: &S, since: Option<i64>, now: i64) -> Result<usize, QueryError> {
        // The period still open at the previous run, or the one holding the
        // query's start: never from the middle of one.
        let start = self.periods.at(since.unwrap_or(self.start)).0;
        if start > now {
            return Ok(0);
        }
        self.range(store, start, now.saturating_add(1), now).await
    }

    async fn recalculate<S: Storage + ?Sized>(
        &self,
        store: &S,
        ranges: &[(i64, i64)],
        now: i64,
    ) -> Result<usize, QueryError> {
        let mut all: Vec<(i64, i64)> = ranges
            .iter()
            .map(|(s, e)| (*s, (*e).min(now.saturating_add(1))))
            .filter(|(s, e)| s < e)
            .map(|(s, e)| self.periods.around(s, e))
            // `twa` and the like look back one period, so the next one changes too.
            .map(|(s, e)| if self.alone { (s, e) } else { (s, self.periods.at(e).1) })
            .collect();
        all.sort_unstable();
        let mut points = 0;
        for (s, e) in merged(all) {
            points += self.range(store, s, e.min(now.saturating_add(1)), now).await?;
        }
        Ok(points)
    }

    /// Calculate `[start, end)`, where `start` begins a period.
    async fn range<S: Storage + ?Sized>(&self, store: &S, start: i64, end: i64, now: i64) -> Result<usize, QueryError> {
        if !self.late && !(self.steady && self.alone) {
            return self.piece(store, start, end, now).await;
        }
        let mut points = 0;
        for (from, to) in self.with_data(store, start, end).await? {
            let mut s = from;
            while s < to {
                let mut e = self.periods.at(s).1;
                // Short periods a day at a time, unless each needs its own look back.
                if self.alone
                    && let Some((_, _, tz)) = self.periods.0.first()
                {
                    let next_day = floor_to(CalUnit::Day, tz, floor_to(CalUnit::Day, tz, s) + DAY + 2 * 3_600_000);
                    e = e.max(next_day);
                }
                if e <= s {
                    break; // the end of the calendar
                }
                points += self.piece(store, s, e.min(to), now).await?;
                s = e;
            }
        }
        Ok(points)
    }

    /// The parts of a long range that may hold readings (or, when values
    /// are removed too, results), in whole periods.
    async fn with_data<S: Storage + ?Sized>(
        &self,
        store: &S,
        start: i64,
        end: i64,
    ) -> Result<Vec<(i64, i64)>, QueryError> {
        if end.saturating_sub(start) <= LONG {
            return Ok(vec![(start, end)]);
        }
        let mut look = self.sources.clone();
        if self.late {
            look.extend(self.sources.iter().map(|(m, _)| (self.save_as.clone(), saved_from(m))));
        }
        let mut found = Vec::new();
        let mut todo = vec![(start, end)];
        while let Some((s, e)) = todo.pop() {
            let mut any = false;
            for (metric, filter) in &look {
                if !store.series(metric, filter, s, e - 1).await?.is_empty() {
                    any = true;
                    break;
                }
            }
            if !any {
                continue;
            }
            if e - s <= LONG {
                let (s, e) = self.periods.around(s, e);
                found.push((s.max(start), e.min(end)));
            } else {
                let mid = s + (e - s) / 2;
                todo.push((mid, e));
                todo.push((s, mid));
            }
        }
        // A look back reads the period before; its effect reaches one further.
        if !self.alone {
            for f in &mut found {
                f.1 = self.periods.at(f.1).1.min(end);
            }
        }
        Ok(merged(found))
    }

    /// Calculate `[start, end)` with one query and store the result.
    async fn piece<S: Storage + ?Sized>(&self, store: &S, start: i64, end: i64, now: i64) -> Result<usize, QueryError> {
        let mut q = self.query.clone();
        let look_back = self.late && !self.alone;
        let from = if look_back { self.periods.at(start.saturating_sub(1)).0 } else { start };
        q.insert("start_absolute".into(), json!(from));
        q.insert("end_absolute".into(), json!(end - 1));
        let req: QueryRequest =
            serde_json::from_value(J::Object(q)).map_err(|e| QueryError::Invalid(vec![e.to_string()]))?;
        let saves = Mutex::new(Vec::new());
        let env = QueryEnv { saves: Some(&saves), ..Default::default() };
        let (done, partial) = kairox_storage::partial::scope(execute_with(store, req, now, env)).await;
        done?;
        // Storage was down and only the log was read: do not store a part as the whole.
        if partial {
            return Err(QueryError::Storage(kairox_core::Error::Unavailable("storage is not reachable".into())));
        }
        let saves = saves.into_inner().unwrap_or_else(|e| e.into_inner());
        if self.late {
            return self.replace(store, start, end, saves).await;
        }
        let points = saves.iter().map(|b| b.points.len()).sum();
        if points > 0 {
            store.write(saves).await?;
        }
        Ok(points)
    }

    /// Make the stored values of `[start, end)` equal to `fresh`: write what
    /// differs, remove what is no longer there. Returns the values it now has.
    async fn replace<S: Storage + ?Sized>(
        &self,
        store: &S,
        start: i64,
        end: i64,
        mut fresh: Vec<WriteBatch>,
    ) -> Result<usize, QueryError> {
        for b in &mut fresh {
            b.points.retain(|p| (start..end).contains(&p.ts));
        }
        let points = fresh.iter().map(|b| b.points.len()).sum();
        let mut stored: HashMap<Tags, BTreeMap<i64, Value>> = HashMap::new();
        let mut names: Vec<&str> = self.sources.iter().map(|s| s.0.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        for m in names {
            for sd in store.scan(&self.save_as, start, end - 1, &saved_from(m)).await? {
                stored.entry(sd.tags).or_default().extend(sd.points.into_iter().map(|p| (p.ts, p.value)));
            }
        }
        let mut gone = stored.clone();
        for b in &mut fresh {
            if let Some(g) = gone.get_mut(&b.tags) {
                b.points.iter().for_each(|p| drop(g.remove(&p.ts)));
            }
            if let Some(old) = stored.get(&b.tags) {
                b.points.retain(|p| old.get(&p.ts) != Some(&p.value));
            }
        }
        fresh.retain(|b| !b.points.is_empty());
        if !fresh.is_empty() {
            store.write(fresh).await?;
        }
        for (tags, values) in gone.into_iter().filter(|(_, v)| !v.is_empty()) {
            let at: Vec<(i64, i64)> = values.into_keys().map(|t| (t, t)).collect();
            // Noted, so that a roll-up of this roll-up follows.
            late::noting_series_deletes(store.delete_series_ranges(&self.save_as, &tags, &at)).await?;
        }
        Ok(points)
    }
}

fn saved_from(metric: &str) -> TagFilter {
    TagFilter::all().with("saved_from", &[metric])
}

/// Join sorted ranges that touch.
fn merged(ranges: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    let mut out: Vec<(i64, i64)> = Vec::new();
    for (s, e) in ranges {
        match out.last_mut() {
            Some(l) if s <= l.1 => l.1 = l.1.max(e),
            _ => out.push((s, e)),
        }
    }
    out
}

/// The next run time after `now`: interval boundaries counted from the epoch.
pub fn next_run(interval_ms: i64, now: i64) -> i64 {
    let i = interval_ms.max(1000);
    now.div_euclid(i) * i + i
}

/// A task's JSON with its id, as `GET /api/v1/rollups` lists it.
pub fn with_id(body: &J, id: &str) -> J {
    let mut m = Map::new();
    m.insert("id".into(), json!(id));
    if let Some(o) = body.as_object() {
        for (k, v) in o {
            if k != "id" {
                m.insert(k.clone(), v.clone());
            }
        }
    }
    J::Object(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairox_core::{Point, Value, WriteBatch};
    use kairox_storage::memory::MemoryStore;
    use kairox_storage::{PointStore, TagFilter};

    const H: i64 = 3_600_000;

    fn task() -> J {
        json!({"name": "hourly", "execution_interval": {"value": 1, "unit": "hours"},
            "rollups": [{"save_as": "cpu.1h", "query": {"start_relative": {"value": 1, "unit": "days"},
                "metrics": [{"name": "cpu", "group_by": [{"name": "tag", "tags": ["host"]}],
                    "aggregators": [{"name": "sum", "sampling": {"value": 1, "unit": "hours"}}]}]}}]})
    }

    #[test]
    fn validation_messages() {
        assert_eq!(validate(&task(), 10 * H).unwrap().interval_ms, H);
        let e = |b: J| validate(&b, 10 * H).err().unwrap();
        assert_eq!(e(json!({"execution_interval": {"value": 1, "unit": "hours"}})), ["name may not be null"]);
        assert_eq!(e(json!({"name": "n"})), ["executionInterval may not be null"]);
        let mut t = task();
        t["rollups"][0]["query"]["metrics"][0]["aggregators"] = json!([{"name": "diff"}]);
        assert_eq!(e(t), ["rollup[0].query[0].aggregator At least one aggregator must be a range aggregator"]);
        let mut t = task();
        t["rollups"][0]["query"].as_object_mut().unwrap().remove("start_relative");
        t["rollups"][0].as_object_mut().unwrap().remove("save_as");
        assert_eq!(
            e(t),
            ["rollup[0].saveAs may not be null", "rollup[0].query.start_time relative or absolute time must be set"]
        );
    }

    #[tokio::test]
    async fn rewrites_the_open_bucket_then_moves_on() {
        let s = MemoryStore::new();
        let day = 1_700_006_400_000; // a UTC midnight
        let write = |pts: Vec<(i64, i64)>| WriteBatch {
            name: "cpu".into(),
            tags: [("host".to_string(), "a".to_string())].into(),
            points: pts.into_iter().map(|(t, v)| Point::new(t, Value::Long(v))).collect(),
        };
        s.write(vec![write(vec![(day + 10, 1), (day + H + 10, 2)])]).await.unwrap();
        let first = run(&s, &task(), None, day + H + 20).await;
        assert_eq!(first, [Outcome { metric: "cpu".into(), save_as: "cpu.1h".into(), points: 2, error: None }]);

        s.write(vec![write(vec![(day + H + 30, 5), (day + 2 * H + 1, 7)])]).await.unwrap();
        let second = run(&s, &task(), Some(day + H + 20), day + 2 * H + 5).await;
        assert_eq!(second[0].points, 2, "the open hour again, and the new one");

        let got = s.scan("cpu.1h", 0, i64::MAX, &TagFilter::all()).await.unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].tags.get("saved_from").map(String::as_str), Some("cpu"));
        let pts: Vec<(i64, f64)> = got[0].points.iter().map(|p| (p.ts, p.value.as_f64())).collect();
        assert_eq!(pts, [(day, 1.0), (day + H, 7.0), (day + 2 * H, 7.0)]);
    }

    #[tokio::test]
    async fn stores_the_series_combined() {
        let s = MemoryStore::new();
        let day = 1_700_006_400_000;
        for (host, v) in [("a", 20), ("b", 30), ("c", 50)] {
            // Readings at different minutes still land in the same hour.
            let points = (0..3).map(|i| Point::new(day + v * 1000 + i * 60_000, Value::Long(v))).collect();
            let tags = [("host".to_string(), host.to_string())].into();
            s.write(vec![WriteBatch { name: "cpu".into(), tags, points }]).await.unwrap();
        }
        let mut t = task();
        t["rollups"][0]["query"]["metrics"][0] = json!({"name": "cpu",
            "aggregators": [{"name": "avg", "sampling": {"value": 1, "unit": "hours"}}],
            "across_series": {"aggregators": ["max", "sum"]}});
        assert!(validate(&t, day + H).is_ok());
        // A second run rewrites the same points.
        for since in [None, Some(day + H / 2)] {
            assert_eq!(run(&s, &t, since, day + H - 1).await[0].points, 2);
        }
        let mut got: Vec<(String, i64, f64)> = s
            .scan("cpu.1h", 0, i64::MAX, &TagFilter::all())
            .await
            .unwrap()
            .iter()
            .flat_map(|sd| sd.points.iter().map(|p| (sd.tags["across_series"].clone(), p.ts, p.value.as_f64())))
            .collect();
        got.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(got, [("max".to_string(), day, 50.0), ("sum".to_string(), day, 100.0)]);
    }

    fn late_task(aggs: J, tz: Option<&str>) -> J {
        let mut t = task();
        t["recalculate_late"] = json!(true);
        t["rollups"][0]["query"]["metrics"][0]["aggregators"] = aggs;
        if let Some(z) = tz {
            t["rollups"][0]["query"]["time_zone"] = json!(z);
        }
        t
    }

    fn cpu(host: &str, pts: impl IntoIterator<Item = (i64, i64)>) -> Vec<WriteBatch> {
        let points = pts.into_iter().map(|(t, v)| Point::new(t, Value::Long(v))).collect();
        vec![WriteBatch { name: "cpu".into(), tags: [("host".to_string(), host.to_string())].into(), points }]
    }

    async fn stored(s: &MemoryStore) -> BTreeMap<(String, i64), f64> {
        let got = s.scan("cpu.1h", 0, i64::MAX, &TagFilter::all()).await.unwrap();
        got.iter().flat_map(|d| d.points.iter().map(|p| ((d.tags["host"].clone(), p.ts), p.value.as_f64()))).collect()
    }

    const MIDNIGHT: i64 = 1_700_006_400_000;

    #[tokio::test]
    async fn starts_at_a_full_period() {
        let s = MemoryStore::new();
        s.write(cpu("a", (0..48 * 60).map(|i| (MIDNIGHT + i * 60_000, 1)))).await.unwrap();
        // The query's start is 15:20 the day before.
        run(&s, &task(), None, MIDNIGHT + 39 * H + H / 3).await;
        let got = stored(&s).await;
        assert_eq!(got.keys().next().unwrap().1, MIDNIGHT + 15 * H);
        assert!(got.iter().all(|((_, t), v)| *v == if *t == MIDNIGHT + 39 * H { 21.0 } else { 60.0 }), "{got:?}");
        // After two days without a run nothing is left out.
        s.write(cpu("a", (48 * 60..96 * 60).map(|i| (MIDNIGHT + i * 60_000, 1)))).await.unwrap();
        run(&s, &task(), Some(MIDNIGHT + 39 * H + H / 3), MIDNIGHT + 96 * H).await;
        assert_eq!(stored(&s).await.len(), 96 - 15);
    }

    #[test]
    fn refuses_what_cannot_be_calculated_again() {
        let sampled = |v: i64, u: &str| late_task(json!([{"name": "sum", "sampling": {"value": v, "unit": u}}]), None);
        for (v, u) in [(1, "minutes"), (8, "hours"), (1, "days"), (1, "weeks"), (1, "months"), (1, "years")] {
            assert!(validate(&sampled(v, u), 10 * H).is_ok(), "{v} {u}");
        }
        for (v, u) in [(5, "hours"), (2, "days"), (3, "months"), (7, "minutes")] {
            let mut t = sampled(v, u);
            assert!(validate(&t, 10 * H).err().unwrap()[0].contains("divides a day evenly"), "{v} {u}");
            assert!(watches(&t, 10 * H).is_empty());
            t["recalculate_late"] = json!(false);
            assert!(validate(&t, 10 * H).is_ok(), "only with the switch on");
        }
        let four = json!([{"name": "sum", "sampling": {"value": 4, "unit": "hours"}}]);
        assert!(validate(&late_task(four.clone(), Some("Asia/Kolkata")), 10 * H).is_ok());
        assert!(validate(&late_task(four, Some("Europe/Berlin")), 10 * H).is_err());
        let mut own = sampled(1, "hours");
        own["rollups"][0]["save_as"] = json!("cpu");
        assert!(validate(&own, 10 * H).err().unwrap()[0].contains("not one of the metrics it reads"));
        let mut twice = sampled(1, "hours");
        let first = twice["rollups"][0].clone();
        twice["rollups"].as_array_mut().unwrap().push(first);
        assert!(validate(&twice, 10 * H).err().unwrap()[0].contains("of its own"));
        assert_eq!(shared_target(&task(), &sampled(1, "hours")).unwrap().0, "cpu.1h");
        let mut t = task();
        t["recalculate_late"] = json!("yes");
        assert!(validate(&t, 10 * H).is_err());
    }

    /// Random readings, late ones, corrections and deletes: afterwards every
    /// stored value equals a calculation from scratch, for all kinds of chains.
    #[tokio::test]
    async fn equals_a_fresh_calculation() {
        let one = |name: &str, v: i64, u: &str| json!({"name": name, "sampling": {"value": v, "unit": u}});
        let chains = [
            (json!([one("sum", 1, "hours")]), None),
            (json!([one("avg", 1, "hours"), one("max", 1, "days")]), None),
            (json!([one("percentile", 4, "hours")]), Some("Asia/Kolkata")),
            (json!([one("count", 1, "days")]), Some("Europe/Berlin")),
            (json!([one("least_squares", 6, "hours")]), None),
            (json!([one("twa", 1, "hours"), one("last", 1, "hours")]), None),
            (json!([{"name": "diff"}, one("sum", 1, "hours")]), Some("Asia/Kolkata")),
            (json!([one("last", 1, "weeks")]), None),
        ];
        // A small generator, so that a failure repeats.
        let mut seed = 7u64;
        let mut rnd = move |n: i64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((seed >> 33) as i64) % n
        };
        // Around the end of summer time in Berlin (27 October 2024).
        let first = 1_729_728_000_000;
        for (mut aggs, tz) in chains {
            if aggs[0]["name"] == "percentile" {
                aggs[0]["percentile"] = json!(0.9);
            }
            let mut t = late_task(aggs, tz);
            t["rollups"][0]["query"].as_object_mut().unwrap().remove("start_relative");
            t["rollups"][0]["query"]["start_absolute"] = json!(first + 5 * H + 17);
            validate(&t, first + 6 * H).unwrap();
            let watch = watches(&t, first + 6 * H).remove(0).2;
            let s = MemoryStore::new();
            let (mut since, mut notes) = (None, Vec::new());
            for hour in 6..120 {
                let now = first + hour * H + rnd(60_000);
                for _ in 0..rnd(4) {
                    let host = ["a", "b"][rnd(2) as usize];
                    // Mostly on time, sometimes up to 100 hours late.
                    let back = if rnd(3) == 0 { rnd(100 * H) } else { rnd(H) };
                    let at = (now - back).max(first + 6 * H);
                    if rnd(6) == 0 {
                        let end = at + rnd(9 * H);
                        s.delete_range("cpu", at, end, &TagFilter::all().with("host", &[host])).await.unwrap();
                        notes.push((at, end + 1));
                    } else {
                        s.write(cpu(host, [(at, rnd(1000))])).await.unwrap();
                        notes.push(watch(at));
                    }
                }
                assert_eq!(run(&s, &t, since, now).await[0].error, None);
                since = Some(now);
                if rnd(5) == 0 {
                    recalculate(&s, &t, 0, &std::mem::take(&mut notes), now).await.unwrap();
                }
            }
            let now = since.unwrap();
            recalculate(&s, &t, 0, &notes, now).await.unwrap();
            let fresh = MemoryStore::new();
            for sd in s.scan("cpu", 0, i64::MAX, &TagFilter::all()).await.unwrap() {
                fresh.write(vec![WriteBatch { name: "cpu".into(), tags: sd.tags, points: sd.points }]).await.unwrap();
            }
            run(&fresh, &t, None, now).await;
            let (got, want) = (stored(&s).await, stored(&fresh).await);
            assert!(!want.is_empty());
            assert_eq!(got, want, "{t}");
        }
    }

    #[tokio::test]
    async fn removes_everything_with_the_metric_and_finds_old_history() {
        let s = MemoryStore::new();
        let mut t = late_task(json!([{"name": "sum", "sampling": {"value": 1, "unit": "hours"}}]), None);
        t["rollups"][0]["query"].as_object_mut().unwrap().remove("start_relative");
        t["rollups"][0]["query"]["start_absolute"] = json!(0);
        // Two readings three years apart; everything since 1970 is asked for.
        s.write(cpu("a", [(MIDNIGHT, 1), (MIDNIGHT - 1100 * 24 * H, 2)])).await.unwrap();
        assert_eq!(run(&s, &t, None, MIDNIGHT + H).await[0].points, 2);
        s.delete_metric("cpu").await.unwrap();
        let all = [(kairox_core::time::MIN_TIME, kairox_core::time::MAX_TIME)];
        assert_eq!(recalculate(&s, &t, 0, &all, MIDNIGHT + H).await.unwrap().error, None);
        assert!(stored(&s).await.is_empty());
    }

    #[test]
    fn next_run_is_on_the_boundary() {
        assert_eq!(next_run(H, 5 * H + 1), 6 * H);
        assert_eq!(next_run(H, 5 * H), 6 * H);
    }
}
