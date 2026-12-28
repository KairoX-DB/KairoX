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
//! previous run (the query's own start on the first run) up to now, and
//! writes the result with a `save_as` aggregator, so the open bucket is
//! rewritten until it closes. To make that rewrite land on the same
//! timestamps, range aggregators are stamped with their bucket start unless
//! they ask for the bucket end. Points that arrive for buckets that already
//! closed are not rolled up again.

use crate::agg::{Aggregator, RANGE};
use crate::{QueryError, QueryRequest, execute, plan};
use kairox_core::RelTime;
use kairox_storage::Storage;
use serde_json::{Map, Value as J, json};

/// A validated task.
pub struct Task {
    pub name: String,
    pub interval_ms: i64,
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
        if let Err(QueryError::Invalid(e)) = plan(&req, now, true) {
            errors.extend(e.into_iter().map(|e| format!("rollup[{i}].{e}")));
        }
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

/// Run every roll-up of a validated task. `since` is the `now` of the
/// previous run (`None` on the first).
pub async fn run<S: Storage + ?Sized>(store: &S, body: &J, since: Option<i64>, now: i64) -> Vec<Outcome> {
    let mut out = Vec::new();
    for r in body.get("rollups").and_then(J::as_array).into_iter().flatten() {
        let save_as = r.get("save_as").and_then(J::as_str).unwrap_or_default().trim().to_string();
        let query = r.get("query").cloned().unwrap_or(J::Null);
        let metric = query.pointer("/metrics/0/name").and_then(J::as_str).unwrap_or_default().to_string();
        let (points, error) = match run_one(store, &query, &save_as, since, now).await {
            Ok(n) => (n, None),
            Err(QueryError::Invalid(e)) => (0, Some(e.join("; "))),
            Err(QueryError::Storage(e)) => (0, Some(e.to_string())),
            Err(QueryError::TooManyPoints(n)) => (0, Some(format!("read more than {n} points"))),
            // Only for queries with `long_after`, which roll-ups do not set.
            Err(QueryError::Long) => (0, Some("the query is too long".into())),
        };
        out.push(Outcome { metric, save_as, points, error });
    }
    out
}

async fn run_one<S: Storage + ?Sized>(
    store: &S,
    query: &J,
    save_as: &str,
    since: Option<i64>,
    now: i64,
) -> Result<usize, QueryError> {
    let req: QueryRequest =
        serde_json::from_value(query.clone()).map_err(|e| QueryError::Invalid(vec![e.to_string()]))?;
    let p = plan(&req, now, true)?;
    let mut start = p.start;
    if let Some(since) = since {
        // The earliest bucket still open at the previous run.
        let resume = p
            .metrics
            .iter()
            .filter_map(|m| m.aggs.iter().find_map(|a: &Aggregator| a.bucket_start(since)))
            .min()
            .unwrap_or(since);
        start = start.max(resume);
    }
    drop(p);

    let mut q = query.clone();
    let o = q.as_object_mut().ok_or_else(|| QueryError::Invalid(vec!["the query must be an object".into()]))?;
    for k in ["start_relative", "end_relative"] {
        o.remove(k);
    }
    o.insert("start_absolute".into(), json!(start));
    o.insert("end_absolute".into(), json!(now));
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
    let req: QueryRequest = serde_json::from_value(q).map_err(|e| QueryError::Invalid(vec![e.to_string()]))?;
    let answer = execute(store, req, now).await?;
    let points = answer["queries"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|q| q["results"].as_array().into_iter().flatten())
        .map(|r| r["values"].as_array().map_or(0, Vec::len))
        .sum();
    Ok(points)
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

    #[test]
    fn next_run_is_on_the_boundary() {
        assert_eq!(next_run(H, 5 * H + 1), 6 * H);
        assert_eq!(next_run(H, 5 * H), 6 * H);
    }
}
