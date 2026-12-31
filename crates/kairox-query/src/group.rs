//! Group by time, value and bin (group by tag is done while reading the
//! series, in `lib.rs`). Rules checked against KairosDB 1.3.0 by
//! `tests/golden`:
//!
//! | Grouper | Group of a point                                            | Answer                     |
//! |---------|-------------------------------------------------------------|----------------------------|
//! | `value` | `value / range_size`, truncated toward zero                 | `{"group_number": n}`      |
//! | `time`  | `((t - query start) / range_size) % group_count`            | `{"group_number": n}`      |
//! | `bin`   | how many bins are less than or equal to the value           | `{"bin_number": n}`        |
//!
//! Groups are listed in the order of their first point. In each result the
//! `group_by` list has these groupers in request order, then `tag`, then
//! `type`, as KairosDB answers.

use crate::GroupBy;
use crate::agg::number;
use kairox_core::{Quality, RelTime, Value};
use serde_json::{Value as J, json};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub enum Grouper {
    Value(i64),
    /// GUESS: months and years count as 30 and 365 days.
    Time {
        range: RelTime,
        range_ms: i64,
        count: i64,
        start: i64,
    },
    /// The bins as given (for the answer) and sorted (for grouping).
    Bin {
        given: Vec<f64>,
        sorted: Vec<f64>,
    },
}

/// Timestamp, series rank, value, quality, server timestamp.
pub type Pt = (i64, usize, Value, Quality, Option<i64>);

impl Grouper {
    /// `None` for `tag`, which is handled elsewhere.
    pub fn parse(g: &GroupBy, query_start: i64) -> Result<Option<Grouper>, String> {
        let whole = |v: Option<&J>| v.and_then(number).filter(|n| n.fract() == 0.0).map(|n| n as i64);
        Ok(Some(match g.name.as_str() {
            "tag" => return Ok(None),
            "value" => match whole(g.range_size.as_ref()) {
                Some(n) if n >= 1 => Grouper::Value(n),
                _ => return Err("rangeSize must be greater than or equal to 1".into()),
            },
            "time" => {
                let range: RelTime = g
                    .range_size
                    .clone()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .filter(|r: &RelTime| r.value >= 1)
                    .ok_or(
                        "rangeSize must be a relative time of at least 1, such as {\"value\": 1, \"unit\": \"hours\"}",
                    )?;
                let count = whole(g.group_count.as_ref())
                    .filter(|n| *n >= 1)
                    .ok_or("groupCount must be greater than or equal to 1")?;
                Grouper::Time { range, range_ms: range.millis().max(1), count, start: query_start }
            }
            "bin" => {
                let given: Vec<f64> = g
                    .bins
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .map(|b| number(b).ok_or_else(|| format!("bins must be numbers, not {b}")))
                    .collect::<Result<_, _>>()?;
                if given.is_empty() {
                    return Err("bins may not be empty".into());
                }
                let mut sorted = given.clone();
                sorted.sort_by(f64::total_cmp);
                Grouper::Bin { given, sorted }
            }
            other => return Err(format!("name '{other}' is not a supported group_by (tag, time, value or bin)")),
        }))
    }

    fn key(&self, p: &Pt) -> i64 {
        match self {
            Grouper::Value(r) => match p.2 {
                Value::Long(v) => v / r,
                Value::Double(v) => (v / *r as f64).trunc() as i64,
                Value::Bool(b) => i64::from(b) / r,
                // Text and arrays have no number: they share one group.
                Value::Text(_) | Value::Array(_) => i64::MIN,
            },
            Grouper::Time { range_ms, count, start, .. } => ((p.0 - start).div_euclid(*range_ms)).rem_euclid(*count),
            Grouper::Bin { sorted, .. } => {
                let v = p.2.as_f64();
                sorted.partition_point(|b| *b <= v) as i64
            }
        }
    }

    /// The `group_by` entry of a result in group `k`.
    pub fn describe(&self, k: i64) -> J {
        match self {
            Grouper::Value(r) => json!({"name": "value", "range_size": r, "group": {"group_number": k}}),
            Grouper::Time { range, count, .. } => json!({
                "name": "time",
                "range_size": {"value": range.value, "unit": format!("{:?}", range.unit).to_uppercase()},
                "group_count": count,
                "group": {"group_number": k},
            }),
            Grouper::Bin { given, .. } => json!({"name": "bin", "bins": given, "group": {"bin_number": k}}),
        }
    }
}

/// Split sorted points into groups, in the order of each group's first point.
/// Without groupers there is one group with an empty key.
pub fn split(groupers: &[Grouper], points: Vec<Pt>) -> Vec<(Vec<i64>, Vec<Pt>)> {
    if groupers.is_empty() {
        return vec![(Vec::new(), points)];
    }
    let mut index: HashMap<Vec<i64>, usize> = HashMap::new();
    let mut out: Vec<(Vec<i64>, Vec<Pt>)> = Vec::new();
    for p in points {
        let key: Vec<i64> = groupers.iter().map(|g| g.key(&p)).collect();
        let i = *index.entry(key.clone()).or_insert_with(|| {
            out.push((key, Vec::new()));
            out.len() - 1
        });
        out[i].1.push(p);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(v: J) -> Result<Option<Grouper>, String> {
        Grouper::parse(&serde_json::from_value(v).unwrap(), 1_000)
    }

    fn pt(t: i64, v: Value) -> Pt {
        (t, 0, v, Quality::Good, None)
    }

    #[test]
    fn value_groups_truncate_toward_zero() {
        let gr = g(json!({"name": "value", "range_size": 10})).unwrap().unwrap();
        let keys: Vec<i64> =
            [-20.0, -19.25, -9.5, 0.0, 9.9, 10.0].into_iter().map(|v| gr.key(&pt(0, Value::Double(v)))).collect();
        assert_eq!(keys, [-2, -1, 0, 0, 0, 1]);
        assert_eq!(gr.key(&pt(0, Value::Long(-7))), 0);
        assert_eq!(g(json!({"name": "value", "range_size": "3"})).unwrap(), Some(Grouper::Value(3)));
        assert!(g(json!({"name": "value", "range_size": 0})).unwrap_err().contains("rangeSize"));
    }

    #[test]
    fn time_groups_count_from_the_query_start() {
        let gr = g(json!({"name": "time", "range_size": {"value": 1, "unit": "minutes"}, "group_count": 3}))
            .unwrap()
            .unwrap();
        let keys: Vec<i64> =
            [1_000, 60_999, 61_000, 121_000, 181_000].into_iter().map(|t| gr.key(&pt(t, Value::Long(0)))).collect();
        assert_eq!(keys, [0, 0, 1, 2, 0]);
        assert_eq!(gr.describe(2)["range_size"]["unit"], "MINUTES");
        assert!(
            g(json!({"name": "time", "range_size": {"value": 1, "unit": "minutes"}}))
                .unwrap_err()
                .contains("groupCount")
        );
    }

    #[test]
    fn bins_count_the_bins_at_or_below() {
        let gr = g(json!({"name": "bin", "bins": [4, "2"]})).unwrap().unwrap();
        let keys: Vec<i64> = [1, 2, 3, 4, 5].into_iter().map(|v| gr.key(&pt(0, Value::Long(v)))).collect();
        assert_eq!(keys, [0, 1, 1, 2, 2]);
        assert_eq!(gr.describe(1), json!({"name": "bin", "bins": [4.0, 2.0], "group": {"bin_number": 1}}));
        assert!(g(json!({"name": "bin", "bins": []})).unwrap_err().contains("bins"));
        assert!(g(json!({"name": "hash"})).unwrap_err().contains("not a supported"));
    }

    #[test]
    fn split_keeps_first_appearance_order() {
        let gr = g(json!({"name": "value", "range_size": 2})).unwrap().unwrap();
        let pts = vec![pt(0, Value::Long(4)), pt(1, Value::Long(0)), pt(2, Value::Long(5)), pt(3, Value::Long(1))];
        let groups = split(std::slice::from_ref(&gr), pts);
        let keys: Vec<i64> = groups.iter().map(|(k, _)| k[0]).collect();
        assert_eq!(keys, [2, 0]);
        assert_eq!(groups[0].1.len(), 2);
        assert_eq!(split(&[], vec![pt(0, Value::Long(1))]).len(), 1);
    }
}
