//! The 21 aggregators of KairosDB 1.3, applied in order as a chain.
//!
//! | Kind   | Aggregators                                                                  |
//! |--------|------------------------------------------------------------------------------|
//! | Range  | `avg` `count` `dev` `first` `last` `least_squares` `max` `min` `percentile` `sum` |
//! | Point  | `diff` `div` `filter` `rate` `sampler` `scale` `score` `sma` `trim`          |
//! | Other  | `gaps` (null markers for empty buckets), `save_as` (writes the result to a new metric) |
//!
//! KairoX adds the historian aggregates `twa`, `interpolate`, `at_time` and
//! `duration_in_state` (see [`crate::historian`]).
//!
//! A gap marker is a `Double(NaN)`, which serializes as JSON `null`;
//! ingestion never stores NaN, so it cannot be confused with data.
//!
//! Range aggregators cut the series into `sampling`-wide buckets (default
//! 1 millisecond, as KairosDB: without sampling they merge points with the
//! same timestamp). As in KairosDB 1.3, buckets are counted from the start
//! of the query start's day (sampling up to days), week (Monday), month or
//! year in the query time zone, whether or not `align_sampling` is set.
//! Each output point is stamped with the bucket start (`align_start_time`),
//! the bucket end (`align_end_time`) or else the first point in the bucket
//! (`last`: the last point). These rules are checked against KairosDB 1.3.0
//! by `tests/golden`.
//!
//! GUESS markers below are behaviours to confirm with the golden tests
//! against KairosDB 1.3.

use crate::historian::{self, Interp};
use crate::time::{Buckets, CalUnit, Step, Tz, anchor_unit, floor_to, parse_tz};
use kairox_core::{RelTime, TimeUnit, Value};
use serde::Deserialize;
use serde_json::Value as J;
use std::collections::BTreeMap;

/// The value a `gaps` marker carries; serialized as `null`.
pub const GAP: Value = Value::Double(f64::NAN);

pub fn is_gap(v: &Value) -> bool {
    matches!(v, Value::Double(d) if d.is_nan())
}

/// One entry of a metric's `aggregators` array.
#[derive(Debug, Clone, Deserialize)]
pub struct AggregatorSpec {
    pub name: String,
    pub sampling: Option<RelTime>,
    #[serde(default)]
    pub align_sampling: bool,
    #[serde(default)]
    pub align_start_time: bool,
    #[serde(default)]
    pub align_end_time: bool,
    pub time_zone: Option<String>,
    /// `percentile`: 0 < p <= 1.
    pub percentile: Option<f64>,
    /// `scale`.
    pub factor: Option<f64>,
    /// `div`.
    pub divisor: Option<f64>,
    /// `rate` and `sampler`.
    pub unit: Option<TimeUnit>,
    /// `filter`: lt, lte, gt, gte, equal, ne.
    pub filter_op: Option<String>,
    /// `filter`: a number (or a numeric string).
    pub threshold: Option<J>,
    /// `trim` aggregator: first, last or both. Range aggregators: a boolean
    /// (only `gaps` uses it: drop empty buckets before and after the data).
    pub trim: Option<J>,
    /// `sma`: window size in points.
    pub size: Option<J>,
    /// `score`: `[{"value": 3, "boundary": "superior"}]`.
    pub thresholds: Option<Vec<ThresholdSpec>>,
    /// `score`: ascending (default) or descending.
    pub order: Option<String>,
    /// `save_as`.
    pub metric_name: Option<String>,
    /// `save_as`: extra tags on the saved series.
    pub tags: Option<BTreeMap<String, String>>,
    /// `save_as`: accepted for compatibility; KairoX keeps data per keyspace retention.
    pub ttl: Option<i64>,
    /// `save_as`: add a `saved_from` tag (default true).
    pub add_saved_from: Option<bool>,
    /// `twa` and `interpolate`: `linear` (default) or `step`.
    pub interpolation: Option<String>,
    /// `duration_in_state`: the state value to time.
    pub state: Option<J>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ThresholdSpec {
    pub value: J,
    pub boundary: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FilterOp {
    Lt,
    Lte,
    Gt,
    Gte,
    Equal,
    Ne,
}

impl FilterOp {
    fn matches(self, v: f64, t: f64) -> bool {
        match self {
            FilterOp::Lt => v < t,
            FilterOp::Lte => v <= t,
            FilterOp::Gt => v > t,
            FilterOp::Gte => v >= t,
            FilterOp::Equal => v == t,
            FilterOp::Ne => v != t,
        }
    }
}

/// `save_as` target.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveAs {
    pub metric: String,
    pub tags: BTreeMap<String, String>,
    pub add_saved_from: bool,
}

/// A number given as a JSON number or a numeric string, as KairosDB accepts.
pub fn number(v: &J) -> Option<f64> {
    match v {
        J::Number(n) => n.as_f64(),
        J::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RangeKind {
    Avg,
    Count,
    Dev,
    First,
    Last,
    LeastSquares,
    Max,
    Min,
    Percentile(f64),
    Sum,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Aggregator {
    Range {
        kind: RangeKind,
        step: Step,
        anchor: CalUnit,
        tz: Tz,
        align_start: bool,
        align_end: bool,
    },
    Diff,
    Div(f64),
    Rate(f64),
    Sampler(f64),
    Scale(f64),
    /// Drop points for which the operation is true.
    Filter(FilterOp, f64),
    /// Points pass through; each empty bucket between the query start and
    /// end gets a null marker at its start.
    Gaps {
        step: Step,
        anchor: CalUnit,
        tz: Tz,
        trim: bool,
    },
    /// Points pass through; the caller writes them to another metric.
    SaveAs(SaveAs),
    /// Thresholds sorted by value; `true` = inferior boundary (value >= t counts).
    Score {
        thresholds: Vec<(f64, bool)>,
        descending: bool,
    },
    Sma(usize),
    Trim {
        first: bool,
        last: bool,
    },
    /// Historian aggregates: `twa`, `interpolate` / `at_time`, `duration_in_state`.
    Historian {
        kind: Historian,
        step: Step,
        anchor: CalUnit,
        tz: Tz,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Historian {
    Twa(Interp),
    Interpolate(Interp),
    /// The last value at or before each bucket start, of any type.
    AtTime,
    /// State value, unit in ms.
    DurationInState(Value, f64),
}

/// KairoX's historian aggregates.
pub const HISTORIAN: [&str; 4] = ["at_time", "duration_in_state", "interpolate", "twa"];

/// The aggregators that cut the series into buckets.
pub const RANGE: [&str; 10] =
    ["avg", "count", "dev", "first", "last", "least_squares", "max", "min", "percentile", "sum"];

pub const NAMES: [&str; 21] = [
    "avg",
    "count",
    "dev",
    "diff",
    "div",
    "filter",
    "first",
    "gaps",
    "last",
    "least_squares",
    "max",
    "min",
    "percentile",
    "rate",
    "sampler",
    "save_as",
    "scale",
    "score",
    "sma",
    "sum",
    "trim",
];

impl Aggregator {
    /// Validate a spec. `query_tz` applies when the aggregator has no `time_zone`.
    pub fn parse(spec: &AggregatorSpec, query_tz: &Tz) -> Result<Aggregator, String> {
        let tz = match &spec.time_zone {
            Some(z) => parse_tz(Some(z))?,
            None => query_tz.clone(),
        };
        let kind = match spec.name.as_str() {
            "avg" => RangeKind::Avg,
            "count" => RangeKind::Count,
            "dev" => RangeKind::Dev,
            "first" => RangeKind::First,
            "last" => RangeKind::Last,
            "least_squares" => RangeKind::LeastSquares,
            "max" => RangeKind::Max,
            "min" => RangeKind::Min,
            "sum" => RangeKind::Sum,
            "percentile" => match spec.percentile {
                Some(p) if p > 0.0 && p <= 1.0 => RangeKind::Percentile(p),
                Some(_) => return Err("percentile must be greater than 0 and less than or equal to 1".into()),
                None => return Err("percentile may not be null".into()),
            },
            "diff" => return Ok(Aggregator::Diff),
            "scale" => {
                return spec.factor.map(Aggregator::Scale).ok_or_else(|| "factor may not be null".to_string());
            }
            "div" => {
                return match spec.divisor {
                    Some(d) if d != 0.0 => Ok(Aggregator::Div(d)),
                    Some(_) => Err("divisor may not be zero".into()),
                    None => Err("divisor may not be null".into()),
                };
            }
            // GUESS: `unit` wins over `sampling`; default 1 millisecond.
            "rate" | "sampler" => {
                let per = match (spec.unit, spec.sampling) {
                    (Some(u), _) => u.millis() as f64,
                    (None, Some(s)) if s.value > 0 => s.millis() as f64,
                    (None, Some(_)) => return Err("sampling value must be greater than 0".into()),
                    (None, None) => 1.0,
                };
                return Ok(if spec.name == "rate" { Aggregator::Rate(per) } else { Aggregator::Sampler(per) });
            }
            "filter" => {
                let op = match spec.filter_op.as_deref().unwrap_or("equal").to_ascii_lowercase().as_str() {
                    "lt" => FilterOp::Lt,
                    "lte" => FilterOp::Lte,
                    "gt" => FilterOp::Gt,
                    "gte" => FilterOp::Gte,
                    "equal" => FilterOp::Equal,
                    "ne" => FilterOp::Ne,
                    o => return Err(format!("filter_op must be lt, lte, gt, gte, equal or ne, not '{o}'")),
                };
                let t = spec.threshold.as_ref().and_then(number).ok_or("threshold must be a number")?;
                return Ok(Aggregator::Filter(op, t));
            }
            "sma" => {
                return match spec.size.as_ref().and_then(number) {
                    Some(n) if n >= 1.0 && n.fract() == 0.0 => Ok(Aggregator::Sma(n as usize)),
                    _ => Err("size must be a whole number of at least 1".into()),
                };
            }
            "trim" => {
                let how = match &spec.trim {
                    None | Some(J::Null) => None,
                    Some(J::String(s)) => Some(s.to_ascii_lowercase()),
                    Some(other) => return Err(format!("trim must be first, last or both, not {other}")),
                };
                let (first, last) = match how.as_deref() {
                    None => (false, false),
                    Some("first") => (true, false),
                    Some("last") => (false, true),
                    Some("both") => (true, true),
                    Some(o) => return Err(format!("trim must be first, last or both, not '{o}'")),
                };
                return Ok(Aggregator::Trim { first, last });
            }
            "score" => {
                let list = spec.thresholds.as_ref().filter(|t| !t.is_empty()).ok_or("thresholds may not be empty")?;
                let mut thresholds = Vec::new();
                for t in list {
                    let v = number(&t.value).ok_or("threshold value must be a number")?;
                    let inferior = match t.boundary.as_deref().map(str::to_ascii_lowercase).as_deref() {
                        None | Some("superior") => false,
                        Some("inferior") => true,
                        Some(o) => return Err(format!("boundary must be superior or inferior, not '{o}'")),
                    };
                    thresholds.push((v, inferior));
                }
                thresholds.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                let descending = match spec.order.as_deref().map(str::to_ascii_lowercase).as_deref() {
                    None | Some("ascending") => false,
                    Some("descending") => true,
                    Some(o) => return Err(format!("order must be ascending or descending, not '{o}'")),
                };
                return Ok(Aggregator::Score { thresholds, descending });
            }
            "save_as" => {
                let metric = spec.metric_name.as_deref().map(str::trim).unwrap_or("");
                if metric.is_empty() {
                    return Err("metric_name may not be empty".into());
                }
                return Ok(Aggregator::SaveAs(SaveAs {
                    metric: metric.to_string(),
                    tags: spec.tags.clone().unwrap_or_default(),
                    add_saved_from: spec.add_saved_from.unwrap_or(true),
                }));
            }
            "twa" | "interpolate" | "at_time" | "duration_in_state" => {
                let interp = match spec.interpolation.as_deref().map(str::to_ascii_lowercase).as_deref() {
                    None | Some("linear") => Interp::Linear,
                    Some("step") => Interp::Step,
                    Some(o) => return Err(format!("interpolation must be linear or step, not '{o}'")),
                };
                let kind = match spec.name.as_str() {
                    "twa" => Historian::Twa(interp),
                    "interpolate" => Historian::Interpolate(interp),
                    "at_time" => Historian::AtTime,
                    _ => {
                        let state = match &spec.state {
                            Some(J::String(s)) => Value::text(s),
                            Some(J::Bool(b)) => Value::Bool(*b),
                            Some(n @ J::Number(_)) => Value::Double(number(n).unwrap_or(f64::NAN)),
                            _ => return Err("state must be a number, a boolean or a string".into()),
                        };
                        Historian::DurationInState(state, spec.unit.map_or(1.0, |u| u.millis() as f64))
                    }
                };
                let sampling = spec.sampling.ok_or_else(|| format!("{} needs a sampling", spec.name))?;
                if sampling.value <= 0 {
                    return Err("sampling value must be greater than 0".into());
                }
                return Ok(Aggregator::Historian {
                    kind,
                    step: Step::new(sampling, &tz)?,
                    anchor: anchor_unit(sampling.unit),
                    tz,
                });
            }
            "gaps" => {
                let sampling = spec.sampling.unwrap_or(RelTime { value: 1, unit: TimeUnit::Milliseconds });
                return Ok(Aggregator::Gaps {
                    step: Step::new(sampling, &tz)?,
                    anchor: anchor_unit(sampling.unit),
                    tz,
                    trim: matches!(spec.trim, Some(J::Bool(true))),
                });
            }
            other => return Err(format!("invalid aggregator name '{other}'")),
        };
        let sampling = spec.sampling.unwrap_or(RelTime { value: 1, unit: TimeUnit::Milliseconds });
        Ok(Aggregator::Range {
            kind,
            step: Step::new(sampling, &tz)?,
            anchor: anchor_unit(sampling.unit),
            tz,
            align_start: spec.align_start_time,
            align_end: spec.align_end_time,
        })
    }

    /// Start of the range bucket holding `t`, for a query that starts in
    /// the same bucket. `None` for aggregators without buckets.
    pub fn bucket_start(&self, t: i64) -> Option<i64> {
        match self {
            Aggregator::Range { step, anchor, tz, .. } => {
                Some(Buckets::new(step.clone(), floor_to(*anchor, tz, t)).bucket(t).0)
            }
            _ => None,
        }
    }

    /// Empty buckets `gaps` would mark between `start` and `end`, roughly;
    /// used to refuse queries that would answer with millions of nulls.
    pub fn marker_estimate(&self, start: i64, end: i64) -> i64 {
        match self {
            Aggregator::Gaps { step, .. } => (end - start) / step.approx_ms().max(1),
            // One output per bucket even without data in it.
            Aggregator::Historian {
                kind: Historian::Interpolate(_) | Historian::AtTime | Historian::DurationInState(..),
                step,
                ..
            } => (end - start) / step.approx_ms().max(1),
            _ => 0,
        }
    }

    /// Whether the aggregator takes text values as they are. The others
    /// work on numbers (booleans count as 0 and 1) and skip text points.
    pub fn takes_text(&self) -> bool {
        matches!(
            self,
            Aggregator::Range { kind: RangeKind::Count | RangeKind::First | RangeKind::Last, .. }
                | Aggregator::Gaps { .. }
                | Aggregator::SaveAs(_)
                | Aggregator::Trim { .. }
                | Aggregator::Historian { kind: Historian::AtTime | Historian::DurationInState(..), .. }
        )
    }

    /// Apply to points sorted by timestamp; output is sorted too. `gaps`
    /// marks buckets up to `query_end`.
    pub fn apply(&self, points: &[(i64, Value)], query_start: i64, query_end: i64) -> Vec<(i64, Value)> {
        self.apply_known(points, &[], query_start, query_end)
    }

    /// [`Self::apply`] for points of one series, where `breaks` are the
    /// timestamps of its points with bad quality: the historian aggregates
    /// stop there ([`historian`]).
    pub fn apply_known(
        &self,
        points: &[(i64, Value)],
        breaks: &[i64],
        query_start: i64,
        query_end: i64,
    ) -> Vec<(i64, Value)> {
        if !self.takes_text() && points.iter().any(|p| !p.1.is_numeric()) {
            let numeric: Vec<(i64, Value)> = points.iter().filter(|p| p.1.is_numeric()).cloned().collect();
            return self.apply_to(&numeric, breaks, query_start, query_end);
        }
        self.apply_to(points, breaks, query_start, query_end)
    }

    /// Whether the output stands for time buckets rather than for points read.
    fn makes_buckets(&self) -> bool {
        matches!(self, Aggregator::Range { .. } | Aggregator::Historian { .. })
    }

    fn apply_to(&self, points: &[(i64, Value)], breaks: &[i64], query_start: i64, query_end: i64) -> Vec<(i64, Value)> {
        match self {
            Aggregator::Range { kind, step, anchor, tz, align_start, align_end } => {
                let origin = floor_to(*anchor, tz, query_start);
                range(points, *kind, &Buckets::new(step.clone(), origin), *align_start, *align_end)
            }
            Aggregator::Diff => {
                points.windows(2).map(|w| (w[1].0, Value::Double(w[1].1.as_f64() - w[0].1.as_f64()))).collect()
            }
            Aggregator::Div(d) => points.iter().map(|(t, v)| (*t, Value::Double(v.as_f64() / *d))).collect(),
            Aggregator::Scale(f) => points.iter().map(|(t, v)| (*t, Value::Double(v.as_f64() * *f))).collect(),
            // GUESS: pairs with equal timestamps are skipped (no infinite rates).
            Aggregator::Rate(per) => points
                .windows(2)
                .filter(|w| w[1].0 != w[0].0)
                .map(|w| {
                    let dv = w[1].1.as_f64() - w[0].1.as_f64();
                    (w[1].0, Value::Double(dv / (w[1].0 - w[0].0) as f64 * *per))
                })
                .collect(),
            Aggregator::Sampler(per) => points
                .windows(2)
                .filter(|w| w[1].0 != w[0].0)
                .map(|w| (w[1].0, Value::Double(w[1].1.as_f64() * *per / (w[1].0 - w[0].0) as f64)))
                .collect(),
            Aggregator::Filter(op, t) => points.iter().filter(|p| !op.matches(p.1.as_f64(), *t)).cloned().collect(),
            Aggregator::SaveAs(_) => points.to_vec(),
            Aggregator::Score { thresholds, descending } => points
                .iter()
                .map(|(t, v)| {
                    let (t, x) = (*t, v.as_f64());
                    let n = thresholds.iter().filter(|(th, inf)| if *inf { x >= *th } else { x > *th }).count();
                    let s = if *descending { thresholds.len() - n } else { n };
                    (t, Value::Double(s as f64))
                })
                .collect(),
            Aggregator::Sma(size) => {
                let mut out = Vec::with_capacity(points.len());
                let mut sum = 0.0;
                for (i, (t, v)) in points.iter().enumerate() {
                    let t = *t;
                    sum += v.as_f64();
                    if i >= *size {
                        sum -= points[i - size].1.as_f64();
                    }
                    if i + 1 >= *size {
                        // Recompute the window when it is small enough, so
                        // rounding drift never builds up over long series.
                        let avg = if *size <= 64 {
                            points[i + 1 - size..=i].iter().map(|p| p.1.as_f64()).sum::<f64>() / *size as f64
                        } else {
                            sum / *size as f64
                        };
                        out.push((t, Value::Double(avg)));
                    }
                }
                out
            }
            Aggregator::Trim { first, last } => {
                let from = usize::from(*first).min(points.len());
                let to = points.len().saturating_sub(usize::from(*last)).max(from);
                points[from..to].to_vec()
            }
            Aggregator::Historian { kind, step, anchor, tz } => {
                let b = Buckets::new(step.clone(), floor_to(*anchor, tz, query_start));
                match kind {
                    Historian::Twa(i) => historian::twa(points, breaks, &b, *i),
                    Historian::Interpolate(i) => historian::interpolate(points, breaks, &b, *i, query_end),
                    Historian::AtTime => historian::at_time(points, breaks, &b, query_end),
                    Historian::DurationInState(state, per) => {
                        historian::duration_in_state(points, breaks, &b, state, *per, query_end)
                    }
                }
            }
            Aggregator::Gaps { step, anchor, tz, trim } => {
                let b = Buckets::new(step.clone(), floor_to(*anchor, tz, query_start));
                let mut out = Vec::with_capacity(points.len());
                let mut i = 0;
                let (mut s, mut e) = b.bucket(query_start);
                while s <= query_end {
                    let from = i;
                    while i < points.len() && points[i].0 < e {
                        i += 1;
                    }
                    if i == from {
                        out.push((s, GAP));
                    } else {
                        out.extend_from_slice(&points[from..i]);
                    }
                    let next = b.bucket(e).1;
                    if next <= e {
                        break; // the end of the calendar
                    }
                    (s, e) = (e, next);
                }
                // Points after the last bucket (the query end) still pass.
                out.extend_from_slice(&points[i..]);
                if *trim {
                    let lead = out.iter().take_while(|p| is_gap(&p.1)).count();
                    let tail = out.iter().rev().take_while(|p| is_gap(&p.1)).count();
                    if lead == out.len() {
                        out.clear();
                    } else {
                        out.truncate(out.len() - tail);
                        out.drain(..lead);
                    }
                }
                out
            }
        }
    }
}

/// Run `chain` in order on points of one series, with `breaks` as in
/// [`Aggregator::apply_known`]; `each` sees the output of every aggregator.
pub fn run(
    chain: &[Aggregator],
    mut values: Vec<(i64, Value)>,
    mut breaks: &[i64],
    start: i64,
    end: i64,
    mut each: impl FnMut(&Aggregator, &[(i64, Value)]),
) -> Vec<(i64, Value)> {
    for a in chain {
        values = a.apply_known(&values, breaks, start, end);
        if a.makes_buckets() {
            breaks = &[];
        }
        each(a, &values);
    }
    values
}

fn range(
    points: &[(i64, Value)],
    kind: RangeKind,
    b: &Buckets,
    align_start: bool,
    align_end: bool,
) -> Vec<(i64, Value)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < points.len() {
        let (b_start, b_end) = b.bucket(points[i].0);
        let from = i;
        while i < points.len() && points[i].0 < b_end {
            i += 1;
        }
        let bucket = &points[from..i];
        let ts = if align_start {
            b_start
        } else if align_end {
            b_end
        } else if kind == RangeKind::Last {
            bucket[bucket.len() - 1].0
        } else {
            bucket[0].0
        };
        reduce(bucket, kind, ts, &mut out);
    }
    out
}

pub(crate) fn reduce(bucket: &[(i64, Value)], kind: RangeKind, ts: i64, out: &mut Vec<(i64, Value)>) {
    let vals = || bucket.iter().map(|p| p.1.as_f64());
    let n = bucket.len() as f64;
    let v = match kind {
        RangeKind::Sum => Value::Double(vals().sum()),
        RangeKind::Avg => Value::Double(vals().sum::<f64>() / n),
        RangeKind::Min => Value::Double(vals().fold(f64::INFINITY, f64::min)),
        RangeKind::Max => Value::Double(vals().fold(f64::NEG_INFINITY, f64::max)),
        RangeKind::Count => Value::Long(bucket.len() as i64),
        RangeKind::First => bucket[0].1.clone(),
        RangeKind::Last => bucket[bucket.len() - 1].1.clone(),
        // Sample standard deviation (Welford). GUESS: 0 for a single point.
        RangeKind::Dev => {
            let (mut mean, mut m2, mut k) = (0.0f64, 0.0f64, 0.0f64);
            for x in vals() {
                k += 1.0;
                let d = x - mean;
                mean += d / k;
                m2 += d * (x - mean);
            }
            Value::Double(if k > 1.0 { (m2 / (k - 1.0)).sqrt() } else { 0.0 })
        }
        RangeKind::Percentile(p) => {
            let mut v: Vec<f64> = vals().collect();
            v.sort_by(f64::total_cmp);
            Value::Double(percentile(&v, p))
        }
        RangeKind::LeastSquares => {
            if bucket.len() == 1 {
                out.push((bucket[0].0, Value::Double(bucket[0].1.as_f64())));
                return;
            }
            let r = Regression::fit(bucket);
            let (first, last) = (bucket[0].0, bucket[bucket.len() - 1].0);
            out.push((first, Value::Double(r.predict(first))));
            if last != first {
                out.push((last, Value::Double(r.predict(last))));
            }
            return;
        }
    };
    out.push((ts, v));
}

/// Ordinary least squares with the same update formulas as Apache Commons
/// Math `SimpleRegression` (used by KairosDB), on raw millisecond
/// timestamps, so results match KairosDB to the last bits.
struct Regression {
    n: f64,
    sum_x: f64,
    sum_y: f64,
    sum_xx: f64,
    sum_xy: f64,
}

impl Regression {
    fn fit(points: &[(i64, Value)]) -> Regression {
        let mut r = Regression { n: 0.0, sum_x: 0.0, sum_y: 0.0, sum_xx: 0.0, sum_xy: 0.0 };
        let (mut xbar, mut ybar) = (0.0f64, 0.0f64);
        for (t, v) in points {
            let (x, y) = (*t as f64, v.as_f64());
            if r.n == 0.0 {
                xbar = x;
                ybar = y;
            } else {
                let fact1 = 1.0 + r.n;
                let fact2 = r.n / (1.0 + r.n);
                let dx = x - xbar;
                let dy = y - ybar;
                r.sum_xx += dx * dx * fact2;
                r.sum_xy += dx * dy * fact2;
                xbar += dx / fact1;
                ybar += dy / fact1;
            }
            r.sum_x += x;
            r.sum_y += y;
            r.n += 1.0;
        }
        r
    }

    fn slope(&self) -> f64 {
        if self.n < 2.0 || self.sum_xx.abs() < 10.0 * f64::MIN_POSITIVE { f64::NAN } else { self.sum_xy / self.sum_xx }
    }

    fn predict(&self, t: i64) -> f64 {
        let b1 = self.slope();
        let b0 = (self.sum_y - b1 * self.sum_x) / self.n;
        b0 + b1 * t as f64
    }
}

/// Percentile of sorted values with linear interpolation between ranks, as
/// KairosDB (Codahale `Snapshot.getValue`). Exact; KairosDB samples above
/// 1,028 points (see docs/plan.md open questions).
pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    let n = sorted.len();
    if n == 0 {
        return f64::NAN;
    }
    let pos = p * (n as f64 + 1.0);
    if pos < 1.0 {
        return sorted[0];
    }
    if pos >= n as f64 {
        return sorted[n - 1];
    }
    let lower = sorted[pos as usize - 1];
    let upper = sorted[pos as usize];
    lower + (pos - pos.floor()) * (upper - lower)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn agg(spec: serde_json::Value) -> Aggregator {
        let s: AggregatorSpec = serde_json::from_value(spec).unwrap();
        Aggregator::parse(&s, &Tz::utc()).unwrap()
    }

    fn l(t: i64, v: i64) -> (i64, Value) {
        (t, Value::Long(v))
    }

    fn d(t: i64, v: f64) -> (i64, Value) {
        (t, Value::Double(v))
    }

    #[test]
    fn default_sampling_merges_equal_timestamps() {
        let pts = [l(1, 1), l(1, 2), l(2, 5)];
        assert_eq!(agg(json!({"name": "sum"})).apply(&pts, 0, 0), vec![d(1, 3.0), d(2, 5.0)]);
    }

    #[test]
    fn range_kinds() {
        let pts =
            [l(0, 2), l(10_000, 4), l(20_000, 4), l(30_000, 4), l(40_000, 5), l(50_000, 5), l(60_000, 7), l(70_000, 9)];
        let one = |name: &str, extra: serde_json::Value| {
            let mut s = json!({"name": name, "sampling": {"value": 1, "unit": "minutes"}});
            s.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            agg(s).apply(&pts, 0, 0)
        };
        assert_eq!(one("count", json!({})), vec![l(0, 6), l(60_000, 2)]);
        assert_eq!(one("first", json!({})), vec![l(0, 2), l(60_000, 7)]);
        assert_eq!(one("last", json!({})), vec![l(50_000, 5), l(70_000, 9)], "last is stamped with the last point");
        assert_eq!(one("avg", json!({}))[0], d(0, 4.0));
        let dev = one("dev", json!({}));
        assert!((dev[0].1.as_f64() - 1.0954451150103321).abs() < 1e-12, "{dev:?}");
        assert_eq!(one("percentile", json!({"percentile": 0.5}))[0], d(0, 4.0));
        assert_eq!(one("percentile", json!({"percentile": 1.0}))[0], d(0, 5.0));
    }

    #[test]
    fn percentile_interpolates() {
        let v = [1.0, 2.0, 3.0, 4.0];
        assert_eq!(percentile(&v, 0.5), 2.5);
        assert_eq!(percentile(&v, 0.1), 1.0);
        assert_eq!(percentile(&v, 0.75), 3.75);
        assert_eq!(percentile(&[7.0], 0.99), 7.0);
    }

    #[test]
    fn least_squares_fits_a_line() {
        let pts = [l(0, 1), l(10, 3), l(20, 5)];
        let out = agg(json!({"name": "least_squares", "sampling": {"value": 1, "unit": "minutes"}})).apply(&pts, 0, 0);
        assert_eq!(out, vec![d(0, 1.0), d(20, 5.0)]);
    }

    #[test]
    fn align_options() {
        let pts = [l(65_000, 1), l(70_000, 2)];
        let s = |extra: serde_json::Value| {
            let mut v = json!({"name": "sum", "sampling": {"value": 1, "unit": "minutes"}});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            agg(v).apply(&pts, 30_000, 30_000)[0].0
        };
        assert_eq!(s(json!({})), 65_000, "first point in bucket");
        assert_eq!(s(json!({"align_start_time": true})), 60_000, "buckets count from the start of the day");
        assert_eq!(s(json!({"align_sampling": true, "align_start_time": true})), 60_000);
        assert_eq!(s(json!({"align_sampling": true, "align_end_time": true})), 120_000);
    }

    #[test]
    fn point_aggregators() {
        let pts = [l(0, 10), l(1000, 30), l(3000, 30)];
        assert_eq!(agg(json!({"name": "diff"})).apply(&pts, 0, 0), vec![d(1000, 20.0), d(3000, 0.0)]);
        assert_eq!(agg(json!({"name": "scale", "factor": 2})).apply(&pts[..1], 0, 0), vec![d(0, 20.0)]);
        assert_eq!(agg(json!({"name": "div", "divisor": 4})).apply(&pts[..1], 0, 0), vec![d(0, 2.5)]);
        let rate = agg(json!({"name": "rate", "unit": "seconds"})).apply(&pts, 0, 0);
        assert_eq!(rate, vec![d(1000, 20.0), d(3000, 0.0)]);
        let sampler = agg(json!({"name": "sampler", "unit": "seconds"})).apply(&pts, 0, 0);
        assert_eq!(sampler, vec![d(1000, 30.0), d(3000, 15.0)]);
    }

    #[test]
    fn validation() {
        let bad = |v: serde_json::Value| {
            let s: AggregatorSpec = serde_json::from_value(v).unwrap();
            Aggregator::parse(&s, &Tz::utc()).unwrap_err()
        };
        assert!(bad(json!({"name": "nope"})).contains("invalid aggregator"));
        assert!(bad(json!({"name": "percentile", "percentile": 1.5})).contains("percentile"));
        assert!(bad(json!({"name": "div", "divisor": 0})).contains("zero"));
        assert!(bad(json!({"name": "scale"})).contains("factor"));
        assert!(bad(json!({"name": "sum", "sampling": {"value": 0, "unit": "hours"}})).contains("greater than 0"));
        assert!(bad(json!({"name": "sum", "time_zone": "Nowhere/City"})).contains("time zone"));
        assert_eq!(NAMES.len(), 21);
        assert!(bad(json!({"name": "sma", "size": 0})).contains("size"));
        assert!(bad(json!({"name": "filter", "filter_op": "gt"})).contains("threshold"));
        assert!(bad(json!({"name": "filter", "filter_op": "between", "threshold": 1})).contains("filter_op"));
        assert!(bad(json!({"name": "trim", "trim": "middle"})).contains("trim"));
        assert!(bad(json!({"name": "score", "thresholds": []})).contains("thresholds"));
        assert!(bad(json!({"name": "score", "thresholds": [{"value": 1}], "order": "asc"})).contains("order"));
        assert!(bad(json!({"name": "save_as"})).contains("metric_name"));
    }

    #[test]
    fn filter_score_sma_trim() {
        let pts = [l(0, 0), l(1, 1), l(2, 2), l(3, 3), l(4, 4)];
        let f = agg(json!({"name": "filter", "filter_op": "gt", "threshold": 2})).apply(&pts, 0, 0);
        assert_eq!(f, vec![l(0, 0), l(1, 1), l(2, 2)], "drops points the operation matches; longs stay longs");
        let f = agg(json!({"name": "filter", "filter_op": "LTE", "threshold": "2"})).apply(&pts, 0, 0);
        assert_eq!(f, vec![l(3, 3), l(4, 4)]);

        let score = |s: serde_json::Value| {
            agg(s).apply(&pts, 0, 0).into_iter().map(|p| p.1.as_f64() as i64).collect::<Vec<_>>()
        };
        assert_eq!(score(json!({"name": "score", "thresholds": [{"value": 3}]})), [0, 0, 0, 0, 1]);
        assert_eq!(
            score(json!({"name": "score", "thresholds": [{"value": 3, "boundary": "inferior"}]})),
            [0, 0, 0, 1, 1]
        );
        let two = json!([{"value": 3}, {"value": 1, "boundary": "INFERIOR"}]);
        assert_eq!(score(json!({"name": "score", "thresholds": two})), [0, 1, 1, 1, 2]);
        assert_eq!(score(json!({"name": "score", "thresholds": two, "order": "descending"})), [2, 1, 1, 1, 0]);

        let sma = agg(json!({"name": "sma", "size": 3})).apply(&pts, 0, 0);
        assert_eq!(sma, vec![d(2, 1.0), d(3, 2.0), d(4, 3.0)]);
        assert_eq!(agg(json!({"name": "sma", "size": "1"})).apply(&pts[..1], 0, 0), vec![d(0, 0.0)]);

        let trim = |how: &str, p: &[(i64, Value)]| agg(json!({"name": "trim", "trim": how})).apply(p, 0, 0);
        assert_eq!(trim("first", &pts), pts[1..]);
        assert_eq!(trim("last", &pts), pts[..4]);
        assert_eq!(trim("both", &pts), pts[1..4]);
        assert!(trim("both", &pts[..1]).is_empty());
        assert!(trim("first", &pts[..1]).is_empty());
        assert_eq!(agg(json!({"name": "trim"})).apply(&pts, 0, 0), pts, "no trim given: unchanged");
    }

    #[test]
    fn gaps_marks_empty_buckets() {
        let gaps = |extra: serde_json::Value, start: i64, end: i64, pts: &[(i64, Value)]| {
            let mut v = json!({"name": "gaps", "sampling": {"value": 20, "unit": "seconds"}});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            agg(v)
                .apply(pts, start, end)
                .into_iter()
                .map(|(t, v)| (t / 1000, (!is_gap(&v)).then(|| v.as_f64())))
                .collect::<Vec<_>>()
        };
        let pts = [l(0, 1), l(5_000, 2), l(30_000, 3), l(90_000, 4)];
        assert_eq!(
            gaps(json!({}), -15_000, 100_000, &pts),
            vec![
                (-20, None),
                (0, Some(1.0)),
                (5, Some(2.0)),
                (30, Some(3.0)),
                (40, None),
                (60, None),
                (90, Some(4.0)),
                (100, None)
            ],
            "a marker at the start of each empty bucket, through the bucket holding the end"
        );
        assert_eq!(
            gaps(json!({"trim": true}), -15_000, 100_000, &pts),
            vec![(0, Some(1.0)), (5, Some(2.0)), (30, Some(3.0)), (40, None), (60, None), (90, Some(4.0))]
        );
        assert!(gaps(json!({"trim": true}), 0, 100_000, &[]).is_empty());
        let gap = agg(json!({"name": "gaps", "sampling": {"value": 1, "unit": "minutes"}}));
        assert_eq!(gap.marker_estimate(0, 3_600_000), 60);
        assert_eq!(serde_json::to_string(&GAP).unwrap(), "null");
    }
}
