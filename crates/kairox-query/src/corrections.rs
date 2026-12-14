//! Corrections that keep originals.
//!
//! Correcting a value writes the new value in place, so queries and
//! aggregates see it, and first records what was there before. The history
//! lives in the hidden metric [`HISTORY`]: one series per corrected series
//! (its tags plus [`METRIC_TAG`] naming the metric), one point per corrected
//! timestamp, whose text value is a JSON array of every correction made at
//! that timestamp, oldest first:
//!
//! ```json
//! [{"at": 1700000100000, "by": "admin", "reason": "sensor swap",
//!   "before": {"value": 12.5, "quality": "bad"}, "after": {"value": 21.3, "quality": "good"}}]
//! ```
//!
//! `before` is `null` when the correction added a missing value. The first
//! entry's `before` is the original. Deleting data does not delete its
//! history.

use kairox_core::{Error, Point, Result, Tags, Timestamp, Value, WriteBatch};
use kairox_storage::{Storage, TagFilter};
use serde_json::{Value as J, json};
use std::collections::BTreeMap;

/// Hidden metric holding correction history. Names starting with
/// [`RESERVED`] are KairoX's own and cannot be written directly.
pub const HISTORY: &str = "_kairox.corrections";
pub const RESERVED: &str = "_kairox.";
/// Tag naming the corrected metric on a history series.
pub const METRIC_TAG: &str = "_metric";

/// Refuse KairoX's own metric names.
pub fn check_name(name: &str) -> std::result::Result<(), String> {
    if name.starts_with(RESERVED) {
        return Err(format!("metric names starting with {RESERVED} are reserved"));
    }
    Ok(())
}

/// Who made a correction and why.
pub struct Author<'a> {
    pub by: &'a str,
    pub reason: &'a str,
    pub at: Timestamp,
    /// The electronic signature the correction was made with (ADR 0021),
    /// kept with the correction.
    pub signature: Option<&'a J>,
}

fn exact(tags: &Tags) -> TagFilter {
    TagFilter { tags: tags.iter().map(|(k, v)| (k.clone(), vec![v.clone()])).collect() }
}

fn point_json(p: Option<&Point>) -> J {
    match p {
        None => J::Null,
        Some(p) => {
            let mut o = json!({"value": p.value, "quality": p.quality.as_str()});
            if let Some(st) = p.server_ts {
                o["server_timestamp"] = json!(st);
            }
            o
        }
    }
}

/// Points of the series with exactly `tags`, by timestamp.
async fn exact_points(
    store: &dyn Storage,
    metric: &str,
    tags: &Tags,
    lo: Timestamp,
    hi: Timestamp,
) -> Result<BTreeMap<Timestamp, Point>> {
    let found = store.scan(metric, lo, hi, &exact(tags)).await?;
    Ok(found.into_iter().filter(|s| &s.tags == tags).flat_map(|s| s.points).map(|p| (p.ts, p)).collect())
}

/// Apply the corrections in `batch` (one series): record the history, then
/// write the new values. Returns the number of values corrected.
pub async fn apply(store: &dyn Storage, batch: WriteBatch, who: &Author<'_>) -> Result<usize> {
    if let Err(e) = check_name(&batch.name) {
        return Err(Error::Storage(e));
    }
    let (Some(lo), Some(hi)) = (batch.points.iter().map(|p| p.ts).min(), batch.points.iter().map(|p| p.ts).max())
    else {
        return Ok(0);
    };
    let before = exact_points(store, &batch.name, &batch.tags, lo, hi).await?;
    let mut htags = batch.tags.clone();
    htags.insert(METRIC_TAG.into(), batch.name.clone());
    let history = exact_points(store, HISTORY, &htags, lo, hi).await?;

    let mut entries: BTreeMap<Timestamp, Vec<J>> = BTreeMap::new();
    for p in &batch.points {
        let list = entries.entry(p.ts).or_insert_with(|| match history.get(&p.ts).map(|h| &h.value) {
            Some(Value::Text(t)) => serde_json::from_str::<Vec<J>>(t).unwrap_or_default(),
            _ => Vec::new(),
        });
        // A timestamp corrected twice in one request: the second sees the first.
        let prior = list.last().filter(|_| list.len() > history_len(&history, p.ts));
        let before_json = match prior {
            Some(e) => e["after"].clone(),
            None => point_json(before.get(&p.ts)),
        };
        let mut entry = json!({"at": who.at, "by": who.by, "reason": who.reason, "before": before_json, "after": point_json(Some(p))});
        if let Some(sig) = who.signature {
            entry["signature"] = sig.clone();
        }
        list.push(entry);
    }
    let n = batch.points.len();
    let hist_points =
        entries.into_iter().map(|(ts, list)| Point::new(ts, Value::text(&J::Array(list).to_string()))).collect();
    // History first: a failure after it leaves a record of a correction
    // not yet made, never a correction without its record.
    store.write(vec![WriteBatch { name: HISTORY.into(), tags: htags, points: hist_points }]).await?;
    store.write(vec![batch]).await?;
    Ok(n)
}

fn history_len(history: &BTreeMap<Timestamp, Point>, ts: Timestamp) -> usize {
    match history.get(&ts).map(|h| &h.value) {
        Some(Value::Text(t)) => serde_json::from_str::<Vec<J>>(t).map_or(0, |v| v.len()),
        _ => 0,
    }
}

/// Correction history of `metric` for the series matching `filter`.
pub async fn history(
    store: &dyn Storage,
    metric: &str,
    filter: &TagFilter,
    start: Timestamp,
    end: Timestamp,
) -> Result<Vec<(Tags, Vec<(Timestamp, J)>)>> {
    let mut f = filter.clone();
    f.tags.insert(METRIC_TAG.into(), vec![metric.to_string()]);
    let found = store.scan(HISTORY, start, end, &f).await?;
    Ok(found
        .into_iter()
        .map(|s| {
            let mut tags = s.tags;
            tags.remove(METRIC_TAG);
            let list = s
                .points
                .into_iter()
                .map(|p| {
                    let h = match &p.value {
                        Value::Text(t) => serde_json::from_str(t).unwrap_or(J::Null),
                        _ => J::Null,
                    };
                    (p.ts, h)
                })
                .collect();
            (tags, list)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairox_core::Quality;
    use kairox_storage::PointStore;
    use kairox_storage::memory::MemoryStore;

    fn tags() -> Tags {
        [("tank".to_string(), "T1".to_string())].into()
    }
    fn batch(points: Vec<Point>) -> WriteBatch {
        WriteBatch { name: "level".into(), tags: tags(), points }
    }

    #[tokio::test]
    async fn keeps_every_original() {
        let s = MemoryStore::new();
        s.write(vec![batch(vec![
            Point::with_quality(10, Value::Double(99.0), Quality::Bad),
            Point::new(20, Value::Long(5)),
        ])])
        .await
        .unwrap();
        // Another series with a superset of the tags must not be touched.
        let mut other = tags();
        other.insert("x".into(), "y".into());
        s.write(vec![WriteBatch {
            name: "level".into(),
            tags: other.clone(),
            points: vec![Point::new(10, Value::Long(1))],
        }])
        .await
        .unwrap();
        let who = Author { by: "admin", reason: "sensor swap", at: 1000, signature: None };
        let n = apply(&s, batch(vec![Point::new(10, Value::Double(42.0)), Point::new(30, Value::Long(7))]), &who)
            .await
            .unwrap();
        assert_eq!(n, 2);
        let who2 = Author { by: "api_key:k", reason: "typo", at: 2000, signature: None };
        apply(&s, batch(vec![Point::new(10, Value::Double(43.0))]), &who2).await.unwrap();

        // Queries see the corrected values.
        let now = exact_points(&s, "level", &tags(), 0, 100).await.unwrap();
        assert_eq!(now[&10].value, Value::Double(43.0));
        assert_eq!(now[&30].value, Value::Long(7));
        assert_eq!(exact_points(&s, "level", &other, 0, 100).await.unwrap()[&10].value, Value::Long(1));

        let h = history(&s, "level", &TagFilter::all(), 0, 100).await.unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].0, tags());
        let (t10, t30) = (&h[0].1[0], &h[0].1[1]);
        assert_eq!(t10.0, 10);
        assert_eq!(t10.1[0]["before"], json!({"value": 99.0, "quality": "bad"}), "the original");
        assert_eq!(t10.1[0]["after"]["value"], json!(42.0));
        assert_eq!(t10.1[1]["before"]["value"], json!(42.0));
        assert_eq!(t10.1[1]["by"], json!("api_key:k"));
        assert_eq!(t30.1[0]["before"], J::Null, "added where nothing was");
        // The history metric is not listed with the corrected metric's data.
        assert_eq!(s.scan("level", 0, 100, &TagFilter::all()).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn same_timestamp_twice_in_one_request() {
        let s = MemoryStore::new();
        s.write(vec![batch(vec![Point::new(10, Value::Long(1))])]).await.unwrap();
        let who = Author { by: "a", reason: "", at: 1, signature: None };
        apply(&s, batch(vec![Point::new(10, Value::Long(2)), Point::new(10, Value::Long(3))]), &who).await.unwrap();
        let h = history(&s, "level", &TagFilter::all(), 0, 100).await.unwrap();
        let list = &h[0].1[0].1;
        assert_eq!(list[0]["before"]["value"], json!(1));
        assert_eq!(list[1]["before"]["value"], json!(2));
    }

    #[tokio::test]
    async fn reserved_names_are_refused() {
        let s = MemoryStore::new();
        let b = WriteBatch { name: HISTORY.into(), tags: tags(), points: vec![Point::new(1, Value::Long(1))] };
        assert!(apply(&s, b, &Author { by: "a", reason: "", at: 1, signature: None }).await.is_err());
    }
}
