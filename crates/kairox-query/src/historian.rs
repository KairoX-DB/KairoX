//! Historian aggregates (KairoX extensions; KairosDB has none of these).
//!
//! | Name                | Output per `sampling` bucket                                           |
//! |---------------------|------------------------------------------------------------------------|
//! | `twa`               | Time-weighted average over the part of the bucket the data covers       |
//! | `interpolate`       | The value at the bucket start, interpolated between the points around it |
//! | `at_time`           | The value at the bucket start: the last point at or before it (sample and hold); any type |
//! | `duration_in_state` | How long the value equalled `state` (a number, boolean or string) in the bucket, in `unit` (default ms) |
//!
//! `twa` and `interpolate` interpolate linearly by default; with
//! `"interpolation": "step"` a value holds until the next point (right for
//! set points, counters of discrete events and on/off signals).
//! `duration_in_state` always holds each value until the next point; the
//! last point holds until the query end.
//!
//! Nothing is extrapolated: a bucket start before the first point or after
//! the last one gets no value from `interpolate`, and `at_time` only holds
//! values forward. Only points inside the query range are used, so start
//! the query a little before the first bucket when the value just before it
//! matters.
//!
//! Bad quality ends what is known: the last good value before a point with bad
//! quality holds up to that point, and nothing is known from there to the next
//! good value. That time counts neither in the average nor in the state, and
//! buckets that lie wholly in it are left out. This needs the points as
//! stored, so it applies to a group of one series, before any aggregator that
//! makes buckets; elsewhere the good points are joined, as by other
//! aggregators.
//!
//! Bucket output timestamps are bucket starts, the buckets are those of the
//! range aggregators (counted from the query start's day, week, month or
//! year in the query time zone).

use crate::time::Buckets;
use kairox_core::Value;
use std::borrow::Cow;

/// How a value moves between two points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interp {
    Linear,
    Step,
}

/// The value at `t`; `None` outside `[first, last]` (and before the first
/// point for step).
pub fn value_at(points: &[(i64, Value)], t: i64, how: Interp) -> Option<f64> {
    let i = points.partition_point(|p| p.0 <= t);
    if i == 0 {
        return None;
    }
    let (t0, v0) = (points[i - 1].0, points[i - 1].1.as_f64());
    if t0 == t || how == Interp::Step {
        return Some(v0);
    }
    let (t1, v1) = (*points.get(i).map(|p| &p.0)?, points[i].1.as_f64());
    Some(v0 + (v1 - v0) * ((t - t0) as f64 / (t1 - t0) as f64))
}

/// Bucket starts from the bucket holding `from` through the one holding `to`.
fn starts(b: &Buckets, from: i64, to: i64) -> impl Iterator<Item = (i64, i64)> + '_ {
    let mut cur = Some(b.bucket(from));
    std::iter::from_fn(move || {
        let (s, e) = cur?;
        cur = (e <= to && e > s).then(|| b.bucket(e));
        Some((s, e))
    })
}

/// Points with nothing unknown between them, and when they stop being known
/// (`None`: they are the newest).
struct Run<'a> {
    points: &'a [(i64, Value)],
    until: Option<i64>,
}

/// Split `points` at `breaks`, the sorted timestamps of points with bad quality.
fn runs<'a>(points: &'a [(i64, Value)], breaks: &[i64]) -> Vec<Run<'a>> {
    let mut out = Vec::new();
    let mut rest = points;
    for &t in breaks {
        let (known, after) = rest.split_at(rest.partition_point(|p| p.0 <= t));
        if !known.is_empty() {
            out.push(Run { points: known, until: Some(t) });
        }
        rest = after;
    }
    if !rest.is_empty() {
        out.push(Run { points: rest, until: None });
    }
    out
}

impl<'a> Run<'a> {
    /// The points, with the last value held to the end of a run that was cut.
    fn held(&self) -> Cow<'a, [(i64, Value)]> {
        match (self.until, self.points.last()) {
            (Some(t), Some(last)) if last.0 < t => {
                let mut p = self.points.to_vec();
                p.push((t, last.1.clone()));
                Cow::Owned(p)
            }
            _ => Cow::Borrowed(self.points),
        }
    }
}

pub fn interpolate(
    points: &[(i64, Value)],
    breaks: &[i64],
    b: &Buckets,
    how: Interp,
    query_end: i64,
) -> Vec<(i64, Value)> {
    let mut out = Vec::new();
    for run in runs(points, breaks) {
        let p = run.held();
        // Step holds the last value to the query end; linear stops at the last point.
        let to = match run.until {
            Some(t) => t - 1,
            None if how == Interp::Step => query_end,
            None => p[p.len() - 1].0,
        };
        out.extend(
            starts(b, p[0].0, to)
                .filter(|&(s, _)| s <= to)
                .filter_map(|(s, _)| value_at(&p, s, how).map(|v| (s, Value::Double(v)))),
        );
    }
    out
}

/// The last value at or before each bucket start, up to the query end:
/// sample and hold for values of any type.
pub fn at_time(points: &[(i64, Value)], breaks: &[i64], b: &Buckets, query_end: i64) -> Vec<(i64, Value)> {
    let mut out = Vec::new();
    for run in runs(points, breaks) {
        let p = run.points;
        let to = run.until.map_or(query_end, |t| t - 1);
        out.extend(starts(b, p[0].0, to).filter(|&(s, _)| s <= to).filter_map(|(s, _)| {
            let i = p.partition_point(|p| p.0 <= s);
            (i > 0).then(|| (s, p[i - 1].1.clone()))
        }));
    }
    out
}

/// `state` matches text by its string and numbers or booleans by number.
fn same_state(v: &Value, state: &Value) -> bool {
    match (v, state) {
        (Value::Text(a), Value::Text(b)) => a == b,
        (Value::Text(_) | Value::Array(_), _) | (_, Value::Text(_) | Value::Array(_)) => false,
        _ => v.as_f64() == state.as_f64(),
    }
}

/// Integral of the value over `[lo, hi]` (inside the data range).
fn integral(points: &[(i64, Value)], lo: i64, hi: i64, how: Interp) -> f64 {
    let mut area = 0.0;
    let (mut t, mut v) = (lo, value_at(points, lo, how).unwrap_or(0.0));
    let from = points.partition_point(|p| p.0 <= lo);
    for p in points[from..].iter().take_while(|p| p.0 < hi) {
        let pv = p.1.as_f64();
        area += match how {
            Interp::Linear => (v + pv) / 2.0,
            Interp::Step => v,
        } * (p.0 - t) as f64;
        (t, v) = (p.0, pv);
    }
    let hv = value_at(points, hi, how).unwrap_or(v);
    area += match how {
        Interp::Linear => (v + hv) / 2.0,
        Interp::Step => v,
    } * (hi - t) as f64;
    area
}

pub fn twa(points: &[(i64, Value)], breaks: &[i64], b: &Buckets, how: Interp) -> Vec<(i64, Value)> {
    // Per bucket: its start, the area, the time it covers, and the value of
    // a point that covers no time.
    let mut sums: Vec<(i64, f64, i64, f64)> = Vec::new();
    for run in runs(points, breaks) {
        let p = run.held();
        let (first, last) = (p[0].0, p[p.len() - 1].0);
        for (s, e) in starts(b, first, last) {
            let (lo, hi) = (s.max(first), e.min(last));
            let (area, ms, at) = if hi > lo {
                (integral(&p, lo, hi, how), hi - lo, 0.0)
            } else if lo == hi && first >= s && first < e {
                // Only one instant of data in the bucket: that value.
                match value_at(&p, lo, how) {
                    Some(v) => (0.0, 0, v),
                    None => continue,
                }
            } else {
                continue;
            };
            match sums.last_mut() {
                Some(l) if l.0 == s => {
                    l.1 += area;
                    l.2 += ms;
                }
                _ => sums.push((s, area, ms, at)),
            }
        }
    }
    sums.into_iter().map(|(s, area, ms, at)| (s, Value::Double(if ms > 0 { area / ms as f64 } else { at }))).collect()
}

pub fn duration_in_state(
    points: &[(i64, Value)],
    breaks: &[i64],
    b: &Buckets,
    state: &Value,
    per: f64,
    query_end: i64,
) -> Vec<(i64, Value)> {
    let mut sums: Vec<(i64, i64)> = Vec::new();
    for run in runs(points, breaks) {
        let p = run.points;
        let end = run.until.unwrap_or(query_end.max(p[p.len() - 1].0));
        for (s, e) in starts(b, p[0].0, end) {
            if s > end || (s == end && run.until.is_some()) {
                break;
            }
            let mut ms = 0i64;
            let from = p.partition_point(|p| p.0 < s).saturating_sub(1);
            for (i, q) in p.iter().enumerate().skip(from) {
                if q.0 >= e {
                    break;
                }
                let next = p.get(i + 1).map_or(end, |n| n.0);
                if same_state(&q.1, state) {
                    ms += next.min(e).min(end) - q.0.max(s);
                }
            }
            match sums.last_mut() {
                Some(l) if l.0 == s => l.1 += ms.max(0),
                _ => sums.push((s, ms.max(0))),
            }
        }
    }
    sums.into_iter().map(|(s, ms)| (s, Value::Double(ms as f64 / per))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::Step;

    fn pts(v: &[(i64, f64)]) -> Vec<(i64, Value)> {
        v.iter().map(|&(t, x)| (t, Value::Double(x))).collect()
    }
    fn b(w: i64) -> Buckets {
        Buckets::new(Step::Fixed(w), 0)
    }
    fn vals(v: &[(i64, Value)]) -> Vec<(i64, f64)> {
        v.iter().map(|p| (p.0, p.1.as_f64())).collect()
    }

    #[test]
    fn value_at_interpolates_inside_the_data_only() {
        let p = pts(&[(10, 0.0), (20, 10.0), (40, 0.0)]);
        assert_eq!(value_at(&p, 15, Interp::Linear), Some(5.0));
        assert_eq!(value_at(&p, 30, Interp::Linear), Some(5.0));
        assert_eq!(value_at(&p, 20, Interp::Linear), Some(10.0));
        assert_eq!(value_at(&p, 40, Interp::Linear), Some(0.0));
        assert_eq!(value_at(&p, 41, Interp::Linear), None, "no extrapolation");
        assert_eq!(value_at(&p, 9, Interp::Linear), None);
        assert_eq!(value_at(&p, 35, Interp::Step), Some(10.0));
        assert_eq!(value_at(&p, 99, Interp::Step), Some(0.0), "step holds forward");
        assert_eq!(value_at(&p, 9, Interp::Step), None);
    }

    #[test]
    fn interpolate_and_at_time() {
        let p = pts(&[(5, 0.0), (25, 20.0)]);
        assert_eq!(vals(&interpolate(&p, &[], &b(10), Interp::Linear, 100)), vec![(10, 5.0), (20, 15.0)]);
        // at_time: sample and hold up to the query end.
        assert_eq!(
            vals(&interpolate(&p, &[], &b(10), Interp::Step, 45)),
            vec![(10, 0.0), (20, 0.0), (30, 20.0), (40, 20.0)]
        );
        assert!(interpolate(&[], &[], &b(10), Interp::Linear, 100).is_empty());
    }

    #[test]
    fn twa_weights_by_time() {
        // 0 for 9 s then 100 for 1 s: plain avg says 50, the time-weighted
        // average over the 10 s with step interpolation is 0*9/10 + ... = 0
        // until the jump; linear ramps 0 -> 100 over the last second.
        let p = pts(&[(0, 0.0), (9_000, 0.0), (10_000, 100.0), (20_000, 100.0)]);
        let step = twa(&p, &[], &b(10_000), Interp::Step);
        assert_eq!(vals(&step), vec![(0, 0.0), (10_000, 100.0)]);
        let lin = twa(&p, &[], &b(10_000), Interp::Linear);
        assert_eq!(vals(&lin), vec![(0, 5.0), (10_000, 100.0)]);
        // A bucket boundary between two points uses the interpolated value there.
        let r = pts(&[(0, 0.0), (20, 20.0)]);
        assert_eq!(vals(&twa(&r, &[], &b(10), Interp::Linear)), vec![(0, 5.0), (10, 15.0)]);
        // Partly covered buckets average over the covered part only.
        let part = pts(&[(5, 10.0), (15, 30.0)]);
        assert_eq!(vals(&twa(&part, &[], &b(10), Interp::Linear)), vec![(0, 15.0), (10, 25.0)]);
        // A single point.
        assert_eq!(vals(&twa(&pts(&[(7, 3.0)]), &[], &b(10), Interp::Linear)), vec![(0, 3.0)]);
        // Uneven spacing: 1 s at 10, then 9 s at 0 (step) -> 1.
        let u = pts(&[(0, 10.0), (1_000, 0.0), (10_000, 0.0)]);
        assert_eq!(vals(&twa(&u, &[], &b(10_000), Interp::Step)), vec![(0, 1.0)]);
    }

    #[test]
    fn duration_in_state_holds_values_until_the_next_point() {
        // Running (1) 0-30, stopped (0) 30-50, running 50 to the query end 100.
        let p = pts(&[(0, 1.0), (30, 0.0), (50, 1.0)]);
        let d = duration_in_state(&p, &[], &b(40), &Value::Long(1), 1.0, 100);
        assert_eq!(vals(&d), vec![(0, 30.0), (40, 30.0), (80, 20.0)]);
        let stopped = duration_in_state(&p, &[], &b(40), &Value::Bool(false), 1.0, 100);
        assert_eq!(vals(&stopped), vec![(0, 10.0), (40, 10.0), (80, 0.0)]);
        // In seconds.
        let s = duration_in_state(&pts(&[(0, 2.0)]), &[], &b(60_000), &Value::Double(2.0), 1000.0, 59_999);
        assert_eq!(vals(&s), vec![(0, 59.999)]);
        // Named states.
        let t = vec![(0, Value::text("RUN")), (10, Value::text("STOP")), (25, Value::text("RUN"))];
        let run = duration_in_state(&t, &[], &b(100), &Value::text("RUN"), 1.0, 39);
        assert_eq!(vals(&run), vec![(0, 24.0)]);
        let held = at_time(&t, &[], &b(10), 39);
        assert_eq!(
            held.iter().map(|p| p.1.clone()).collect::<Vec<_>>(),
            vec![Value::text("RUN"), Value::text("STOP"), Value::text("STOP"), Value::text("RUN")]
        );
    }

    #[test]
    fn bad_quality_ends_what_is_known() {
        // 10 from 0, last seen at 30; back at 70 with 20.
        let p = pts(&[(0, 10.0), (20, 10.0), (70, 20.0), (100, 20.0)]);
        let gap = [30, 40];
        for how in [Interp::Linear, Interp::Step] {
            // Joined, 20-70 would pull the averages up; known time only does not.
            assert_eq!(vals(&twa(&p, &gap, &b(50), how)), vec![(0, 10.0), (50, 20.0)]);
            assert_eq!(vals(&twa(&p, &gap, &b(100), how)), vec![(0, (300.0 + 600.0) / 60.0)]);
            assert_eq!(
                vals(&interpolate(&p, &gap, &b(10), how, 100)),
                vec![(0, 10.0), (10, 10.0), (20, 10.0), (70, 20.0), (80, 20.0), (90, 20.0), (100, 20.0)]
            );
        }
        let held: Vec<i64> = at_time(&p, &gap, &b(10), 100).iter().map(|v| v.0).collect();
        assert_eq!(held, vec![0, 10, 20, 70, 80, 90, 100]);
        // 20-30 only until the bad point; the bucket at 40 is unknown, not 0.
        let d = duration_in_state(&p, &gap, &b(20), &Value::Long(10), 1.0, 100);
        assert_eq!(vals(&d), vec![(0, 20.0), (20, 10.0), (60, 0.0), (80, 0.0), (100, 0.0)]);
        // Nothing is held past a bad point that is the newest.
        assert_eq!(vals(&at_time(&p[..2], &[30], &b(10), 100)), vec![(0, 10.0), (10, 10.0), (20, 10.0)]);
        // Bad points before the first good one change nothing.
        assert_eq!(twa(&p, &[-5], &b(50), Interp::Linear), twa(&p, &[], &b(50), Interp::Linear));
        assert!(twa(&[], &gap, &b(50), Interp::Linear).is_empty());
    }
}
