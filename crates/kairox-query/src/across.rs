//! Across-series (vertical) aggregation: a metric's `across_series`, a
//! KairoX extension.
//!
//! Without it KairoX answers as KairosDB does: the raw points of every series
//! in a group are pooled, then the aggregator chain runs on the pool. The
//! `min` of an hour is then the lowest single reading of any series, and the
//! `sum` adds up every reading.
//!
//! With it, a query takes two steps:
//!
//! 1. **Per series (horizontal):** the aggregator chain runs on each series on
//!    its own, giving one value per series and time bucket.
//! 2. **Across series (vertical):** for each bucket, the values of the series
//!    in a group are combined by each aggregator of `across_series`.
//!
//! The series must share timestamps for step 2, so in this mode range
//! aggregators stamp their results with the bucket start, unless they ask for
//! the bucket end. A series without a value in a bucket is left out of that
//! bucket; `series_count` in the answer says how many took part.

use crate::agg::{self, Aggregator, GAP, RangeKind, is_gap};
use crate::group::Pt;
use crate::types::Types;
use kairox_core::{Quality, Value};
use serde::Deserialize;
use std::collections::BTreeMap;

/// The tag `save_as` adds to combined results, naming the [`Across`] aggregator.
pub const TAG: &str = "across_series";

/// A metric's `across_series` as written in the query.
#[derive(Deserialize)]
pub struct AcrossSpec {
    pub aggregators: Vec<String>,
}

/// How the values of several series become one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Across {
    Avg,
    Count,
    Max,
    Min,
    Sum,
}

impl Across {
    pub fn name(self) -> &'static str {
        match self {
            Across::Avg => "avg",
            Across::Count => "count",
            Across::Max => "max",
            Across::Min => "min",
            Across::Sum => "sum",
        }
    }

    fn parse(name: &str) -> Result<Across, String> {
        [Across::Avg, Across::Count, Across::Max, Across::Min, Across::Sum]
            .into_iter()
            .find(|a| a.name() == name)
            .ok_or_else(|| format!("aggregators must be avg, count, max, min or sum, not '{name}'"))
    }
}

/// Check `across_series` against the metric's aggregator chain, and make the
/// chain stamp its buckets the same way for every series. Repeated
/// aggregators count once.
pub fn prepare(spec: &AcrossSpec, chain: &mut [Aggregator]) -> Result<Vec<Across>, String> {
    let mut across = Vec::new();
    for name in &spec.aggregators {
        let a = Across::parse(name)?;
        if !across.contains(&a) {
            across.push(a);
        }
    }
    if across.is_empty() {
        return Err("aggregators may not be empty".into());
    }
    // Whether the chain's output has the same timestamps for every series.
    let mut shared = false;
    let mut saves = false;
    for a in chain {
        if saves && !matches!(a, Aggregator::SaveAs(_)) {
            return Err("save_as must be the last aggregator: it stores the combined result".to_string());
        }
        match a {
            // Two points on a line, at the times of the series' own points.
            Aggregator::Range { kind: RangeKind::LeastSquares, .. } => shared = false,
            Aggregator::Range { align_start, align_end, .. } => {
                *align_start |= !*align_end;
                shared = true;
            }
            Aggregator::Historian { .. } => shared = true,
            Aggregator::SaveAs(_) => saves = true,
            _ => {}
        }
    }
    if !shared {
        return Err("needs an aggregator with a sampling, such as avg, so that the series share time buckets \
                    (least_squares does not)"
            .into());
    }
    Ok(across)
}

/// One time bucket of a group, over its series.
#[derive(Debug, Clone, PartialEq)]
struct Bucket {
    series: i64,
    sum: f64,
    min: f64,
    max: f64,
}

/// Step 1 and 2 for one group, ready to be read per [`Across`] aggregator.
pub struct Combined {
    /// Series with points in the group.
    pub series: usize,
    buckets: Vec<(i64, Bucket)>,
}

impl Combined {
    /// Run `chain` on each series of `points` (sorted by time) and combine
    /// the results per timestamp. Only values of `types` take part.
    pub fn new(chain: &[Aggregator], points: &[Pt], types: Types, start: i64, end: i64) -> Combined {
        // Per series, its good points and the times of its bad ones.
        type Series = (Vec<(i64, Value)>, Vec<i64>);
        let mut by_series: BTreeMap<usize, Series> = BTreeMap::new();
        for (t, rank, v, quality, _) in points {
            let (good, breaks) = by_series.entry(*rank).or_default();
            if *quality == Quality::Bad {
                breaks.push(*t);
            } else if types.has(v) {
                good.push((*t, v.clone()));
            }
        }
        Combined::of(
            by_series.into_values().map(|(values, breaks)| agg::run(chain, values, &breaks, start, end, |_, _| {})),
        )
    }

    /// Step 2 only: combine series that went through the chain.
    pub fn of(results: impl ExactSizeIterator<Item = Vec<(i64, Value)>>) -> Combined {
        let series = results.len();
        let mut buckets: BTreeMap<i64, Bucket> = BTreeMap::new();
        for values in results {
            for (t, v) in values.into_iter().filter(|(_, v)| v.is_numeric()) {
                let b = buckets.entry(t).or_insert(Bucket {
                    series: 0,
                    sum: 0.0,
                    min: f64::INFINITY,
                    max: f64::NEG_INFINITY,
                });
                // A `gaps` marker keeps the bucket in the answer, without a value.
                if !is_gap(&v) {
                    let x = v.as_f64();
                    b.series += 1;
                    b.sum += x;
                    b.min = b.min.min(x);
                    b.max = b.max.max(x);
                }
            }
        }
        Combined { series, buckets: buckets.into_iter().collect() }
    }

    /// Keep the first `n` buckets, or the last `n`.
    pub fn limit(&mut self, n: usize, last: bool) {
        if last {
            self.buckets.drain(..self.buckets.len().saturating_sub(n));
        } else {
            self.buckets.truncate(n);
        }
    }

    /// The combined value of each bucket; a bucket no series has a value in
    /// is a gap (`count`: 0).
    pub fn values(&self, across: Across) -> Vec<(i64, Value)> {
        self.buckets
            .iter()
            .map(|(t, b)| {
                let v = match across {
                    Across::Count => Value::Long(b.series),
                    _ if b.series == 0 => GAP,
                    Across::Avg => Value::Double(b.sum / b.series as f64),
                    Across::Max => Value::Double(b.max),
                    Across::Min => Value::Double(b.min),
                    Across::Sum => Value::Double(b.sum),
                };
                (*t, v)
            })
            .collect()
    }

    /// How many series had a value in each bucket.
    pub fn series_count(&self) -> Vec<(i64, i64)> {
        self.buckets.iter().map(|(t, b)| (*t, b.series)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{QueryError, execute};
    use kairox_core::{Point, WriteBatch};
    use kairox_storage::PointStore;
    use kairox_storage::memory::MemoryStore;
    use serde_json::{Value as J, json};

    const H: i64 = 3_600_000;

    fn batch(id: &str, side: &str, points: Vec<Point>) -> WriteBatch {
        let tags = [("id".to_string(), id.to_string()), ("side".to_string(), side.to_string())].into();
        WriteBatch { name: "m".into(), tags, points }
    }

    /// Hour 0: a, b and c average 20, 30 and 50, each with readings around
    /// that, at their own times and in different numbers. Hour 1: b is silent.
    async fn store() -> MemoryStore {
        let s = MemoryStore::new();
        let p = |t: i64, v: i64| Point::new(t, Value::Long(v));
        s.write(vec![
            batch("a", "left", vec![p(5_000, 10), p(65_000, 30), p(H + 1_000, 40)]),
            batch("b", "left", vec![p(7_000, 25), p(20_000, 30), p(90_000, 35)]),
            batch("c", "right", vec![p(1_000, 20), p(2_000, 50), p(3_000, 50), p(4_000, 80), p(H + 9_000, 60)]),
        ])
        .await
        .unwrap();
        s
    }

    async fn ask(s: &MemoryStore, metric: J) -> Result<J, QueryError> {
        let q = json!({"start_absolute": 0, "end_absolute": 3 * H - 1, "metrics": [metric]});
        execute(s, serde_json::from_value(q).unwrap(), 3 * H).await.map(|r| r["queries"][0].clone())
    }

    fn query(across: J, extra: J) -> J {
        let mut m = json!({"name": "m", "across_series": {"aggregators": across},
            "aggregators": [{"name": "avg", "sampling": {"value": 1, "unit": "hours"}}]});
        m.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        m
    }

    async fn error(m: J) -> String {
        match ask(&store().await, m).await {
            Err(QueryError::Invalid(e)) => e.join("; "),
            other => panic!("expected a refusal, got {:?}", other.map_err(|_| "another error")),
        }
    }

    #[tokio::test]
    async fn combines_the_value_of_each_series() {
        let r =
            ask(&store().await, query(json!(["min", "max", "avg", "sum", "count", "min"]), json!({}))).await.unwrap();
        assert_eq!(r["sample_size"], 11);
        let results = r["results"].as_array().unwrap();
        let of = |i: usize| (results[i]["across_series"]["aggregator"].as_str().unwrap(), &results[i]["values"]);
        assert_eq!(results.len(), 5, "a repeated aggregator counts once");
        assert_eq!(of(0), ("min", &json!([[0, 20.0], [H, 40.0]])));
        assert_eq!(of(1), ("max", &json!([[0, 50.0], [H, 60.0]])));
        assert_eq!(of(2), ("avg", &json!([[0, 100.0 / 3.0], [H, 50.0]])));
        assert_eq!(of(3), ("sum", &json!([[0, 100.0], [H, 100.0]])));
        assert_eq!(of(4), ("count", &json!([[0, 3], [H, 2]])));
        for x in results {
            assert_eq!(x["across_series"]["series"], 3);
            assert_eq!(x["across_series"]["series_count"], json!([[0, 3], [H, 2]]), "b has no value in hour 1");
        }
    }

    #[tokio::test]
    async fn without_it_the_readings_are_pooled_as_before() {
        let s = store().await;
        for (name, want) in [("min", 10.0), ("max", 80.0), ("sum", 330.0), ("avg", 330.0 / 9.0)] {
            let m = json!({"name": "m", "aggregators": [
                {"name": name, "align_start_time": true, "sampling": {"value": 1, "unit": "hours"}}]});
            let r = ask(&s, m).await.unwrap();
            assert_eq!(r["results"][0]["values"][0], json!([0, want]), "{name}");
            assert!(r["results"][0].get("across_series").is_none());
        }
    }

    #[tokio::test]
    async fn combines_inside_each_group() {
        let s = store().await;
        let by_tag = json!({"group_by": [{"name": "tag", "tags": ["side"]}]});
        let r = ask(&s, query(json!(["sum"]), by_tag)).await.unwrap();
        assert_eq!(r["results"][0]["group_by"][0]["group"], json!({"side": "left"}));
        assert_eq!(r["results"][0]["values"], json!([[0, 50.0], [H, 40.0]]));
        assert_eq!(r["results"][0]["across_series"]["series"], 2);
        assert_eq!(r["results"][1]["values"], json!([[0, 50.0], [H, 60.0]]));

        let by_time = json!({"group_by": [
            {"name": "time", "range_size": {"value": 1, "unit": "hours"}, "group_count": 24}]});
        let r = ask(&s, query(json!(["max"]), by_time)).await.unwrap();
        assert_eq!(r["results"][0]["values"], json!([[0, 50.0]]));
        assert_eq!(r["results"][1]["values"], json!([[H, 60.0]]));
        assert_eq!(r["results"][1]["across_series"]["series"], 2);
    }

    #[tokio::test]
    async fn limit_and_order_count_combined_values() {
        let s = store().await;
        let values = async |extra: J| {
            let r = ask(&s, query(json!(["sum"]), extra)).await.unwrap();
            (r["results"][0]["values"].clone(), r["results"][0]["across_series"]["series_count"].clone())
        };
        assert_eq!(values(json!({"limit": 1})).await, (json!([[0, 100.0]]), json!([[0, 3]])));
        assert_eq!(values(json!({"limit": 1, "order": "desc"})).await, (json!([[H, 100.0]]), json!([[H, 2]])));
        assert_eq!(values(json!({"order": "desc"})).await.1, json!([[H, 2], [0, 3]]));
    }

    #[tokio::test]
    async fn chains_gaps_and_bucket_ends() {
        let s = store().await;
        let hour = json!({"value": 1, "unit": "hours"});
        // Hour 2 is empty for every series; hour 1 only for b.
        let chain = json!({"aggregators": [{"name": "avg", "sampling": hour}, {"name": "scale", "factor": 2},
            {"name": "gaps", "sampling": hour}]});
        let r = ask(&s, query(json!(["sum", "count"]), chain)).await.unwrap();
        assert_eq!(r["results"][0]["values"], json!([[0, 200.0], [H, 200.0], [2 * H, null]]));
        assert_eq!(r["results"][1]["values"], json!([[0, 3], [H, 2], [2 * H, 0]]));

        let end = json!({"aggregators": [{"name": "max", "sampling": hour, "align_end_time": true}]});
        let r = ask(&s, query(json!(["min"]), end)).await.unwrap();
        assert_eq!(r["results"][0]["values"], json!([[H, 30.0], [2 * H, 40.0]]));
    }

    #[tokio::test]
    async fn bad_and_text_values_do_not_take_part() {
        let s = store().await;
        let mut bad = Point::new(10, Value::Long(9_999));
        bad.quality = Quality::Bad;
        s.write(vec![batch("d", "right", vec![bad]), batch("e", "right", vec![Point::new(10, Value::text("RUN"))])])
            .await
            .unwrap();
        let last = json!({"aggregators": [{"name": "last", "sampling": {"value": 1, "unit": "hours"}}]});
        let r = ask(&s, query(json!(["max"]), last)).await.unwrap();
        assert_eq!(r["results"][0]["values"], json!([[0, 80.0], [H, 60.0]]));
        assert_eq!(r["results"][0]["across_series"]["series_count"], json!([[0, 3], [H, 2]]));
    }

    #[tokio::test]
    async fn refuses_what_cannot_be_combined() {
        assert!(error(query(json!([]), json!({}))).await.contains("across_series aggregators may not be empty"));
        assert!(error(query(json!(["dev"]), json!({}))).await.contains("not 'dev'"));
        assert!(error(query(json!(["avg"]), json!({"aggregators": []}))).await.contains("needs an aggregator"));
        let of = |list: J| query(json!(["avg"]), json!({"aggregators": list}));
        let hour = json!({"value": 1, "unit": "hours"});
        assert!(error(of(json!([{"name": "diff"}]))).await.contains("needs an aggregator"));
        assert!(error(of(json!([{"name": "least_squares", "sampling": hour}]))).await.contains("needs an aggregator"));
        let save_first = json!([{"name": "save_as", "metric_name": "x"}, {"name": "avg", "sampling": hour}]);
        assert!(error(of(save_first)).await.contains("save_as must be the last"));
        let e = error(of(json!([{"name": "nope"}]))).await;
        assert!(e.contains("invalid aggregator") && !e.contains("across_series"), "{e}");
    }
}
