//! Range aggregation while reading.
//!
//! A chain that starts with a range aggregator (`avg` per day over four
//! years, say) needs only one bucket of each series at a time, so its points
//! are folded as they arrive ([`PointStore::scan_stream`]) instead of being
//! collected first. The answer is the same to the last bit: each series is
//! folded in time order with the same arithmetic as [`crate::agg`].
//!
//! It applies when every group is one series, or with `across_series` (which
//! aggregates per series); otherwise points of several series are pooled in
//! time order, which needs all of them.
//!
//! [`PointStore::scan_stream`]: kairox_storage::PointStore::scan_stream

use crate::agg::{Aggregator, RangeKind, reduce};
use crate::time::{Buckets, floor_to};
use crate::types::Types;
use kairox_core::{Quality, Value};
use kairox_storage::stream::Chunk;

/// The bucket being filled.
struct Open {
    start: i64,
    end: i64,
    /// First and last point used.
    first: (i64, Value),
    last: (i64, Value),
    count: i64,
    /// Sum, minimum or maximum so far; mean and squares for `dev`.
    acc: f64,
    m2: f64,
}

/// One range aggregator over one series.
pub struct Fold {
    kind: RangeKind,
    buckets: Buckets,
    align_start: bool,
    align_end: bool,
    takes_text: bool,
    open: Option<Open>,
    /// Points of the open bucket, for the kinds that need all of them.
    held: Vec<(i64, Value)>,
    out: Vec<(i64, Value)>,
    /// Points seen, those of bad quality included.
    pub read: u64,
    /// Types of the points used. With several the series has more than one
    /// result ([`crate::types`]), which this cannot make.
    pub types: Types,
}

impl Fold {
    /// `None` when `agg` is not a range aggregator.
    pub fn new(agg: &Aggregator, query_start: i64) -> Option<Fold> {
        let Aggregator::Range { kind, step, anchor, tz, align_start, align_end } = agg else { return None };
        Some(Fold {
            kind: *kind,
            buckets: Buckets::new(step.clone(), floor_to(*anchor, tz, query_start)),
            align_start: *align_start,
            align_end: *align_end,
            takes_text: agg.takes_text(),
            open: None,
            held: Vec::new(),
            out: Vec::new(),
            read: 0,
            types: Types::default(),
        })
    }

    /// Points later than every one before.
    pub fn push(&mut self, chunk: Chunk) {
        self.read += chunk.len() as u64;
        match chunk {
            Chunk::Longs(ts, v) => {
                self.types.add(&Value::Long(0));
                self.numbers(&ts, &v, |v| *v as f64, |v| Value::Long(*v))
            }
            Chunk::Doubles(ts, v) => {
                self.types.add(&Value::Double(0.0));
                self.numbers(&ts, &v, |v| *v, |v| Value::Double(*v))
            }
            Chunk::Points(points) => {
                for p in points {
                    let usable = p.value.is_numeric() || self.takes_text && !matches!(p.value, Value::Array(_));
                    if usable && p.quality != Quality::Bad {
                        self.types.add(&p.value);
                        self.numbers(&[p.ts], &[p.value], Value::as_f64, Value::clone);
                    }
                }
            }
        }
    }

    fn numbers<T>(&mut self, ts: &[i64], values: &[T], num: impl Fn(&T) -> f64, value: impl Fn(&T) -> Value) {
        let mut i = 0;
        while i < ts.len() {
            if self.open.as_ref().is_none_or(|b| ts[i] >= b.end) {
                self.close();
                let (start, end) = self.buckets.bucket(ts[i]);
                let first = (ts[i], value(&values[i]));
                // The start value std uses for a sum, so that -0.0 stays -0.0.
                let zero = std::iter::empty::<f64>().sum();
                let acc = match self.kind {
                    RangeKind::Min => f64::INFINITY,
                    RangeKind::Max => f64::NEG_INFINITY,
                    RangeKind::Dev => 0.0,
                    _ => zero,
                };
                self.open = Some(Open { start, end, last: first.clone(), first, count: 0, acc, m2: 0.0 });
            }
            let Some(b) = &mut self.open else { return };
            // The first point is in the bucket even at the end of the calendar.
            let n = 1 + ts[i + 1..].partition_point(|t| *t < b.end);
            let run = &values[i..i + n];
            match self.kind {
                RangeKind::Sum | RangeKind::Avg => b.acc = run.iter().fold(b.acc, |a, v| a + num(v)),
                RangeKind::Min => b.acc = run.iter().fold(b.acc, |a, v| a.min(num(v))),
                RangeKind::Max => b.acc = run.iter().fold(b.acc, |a, v| a.max(num(v))),
                RangeKind::Dev => {
                    let mut k = b.count as f64;
                    for v in run {
                        let x = num(v);
                        k += 1.0;
                        let d = x - b.acc;
                        b.acc += d / k;
                        b.m2 += d * (x - b.acc);
                    }
                }
                RangeKind::Count | RangeKind::First | RangeKind::Last => {}
                RangeKind::Percentile(_) | RangeKind::LeastSquares => {
                    self.held.extend(ts[i..i + n].iter().zip(run).map(|(t, v)| (*t, value(v))));
                }
            }
            b.count += n as i64;
            b.last = (ts[i + n - 1], value(&run[n - 1]));
            i += n;
        }
    }

    fn close(&mut self) {
        let Some(b) = self.open.take() else { return };
        let ts = if self.align_start {
            b.start
        } else if self.align_end {
            b.end
        } else if self.kind == RangeKind::Last {
            b.last.0
        } else {
            b.first.0
        };
        let v = match self.kind {
            RangeKind::Sum | RangeKind::Min | RangeKind::Max => Value::Double(b.acc),
            RangeKind::Avg => Value::Double(b.acc / b.count as f64),
            RangeKind::Count => Value::Long(b.count),
            RangeKind::First => b.first.1,
            RangeKind::Last => b.last.1,
            RangeKind::Dev => Value::Double(if b.count > 1 { (b.m2 / (b.count as f64 - 1.0)).sqrt() } else { 0.0 }),
            RangeKind::Percentile(_) | RangeKind::LeastSquares => {
                reduce(&self.held, self.kind, ts, &mut self.out);
                self.held.clear();
                return;
            }
        };
        self.out.push((ts, v));
    }

    pub fn finish(mut self) -> Vec<(i64, Value)> {
        self.close();
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agg::{AggregatorSpec, RANGE};
    use crate::time::parse_tz;
    use kairox_core::Point;
    use serde_json::json;

    /// Values whose sums depend on the order of addition, in uneven steps.
    fn points(kind: usize) -> Vec<Point> {
        let mut x = 0x2545_f491_4f6c_dd1du64;
        let mut ts = 1_700_000_000_000i64;
        (0..5000)
            .map(|i| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                ts += 1 + (x % 600_000) as i64;
                let n = (x >> 20) as i64 % 1_000_000;
                match (kind, i % 50) {
                    (0, _) => Point::new(ts, Value::Long(n)),
                    (1, _) => Point::new(ts, Value::Double(n as f64 / 7.0 - 9e4)),
                    (2, _) => Point::new(ts, Value::Double(-0.0)),
                    (_, 3) => Point::new(ts, Value::text("off")),
                    (_, 4) => Point::new(ts, Value::Bool(n % 2 == 0)),
                    (_, 5) => Point::with_quality(ts, Value::Long(n), Quality::Bad),
                    (_, 6) => Point::with_quality(ts, Value::Double(0.1), Quality::Uncertain),
                    _ => Point::new(ts, Value::Double(n as f64 / 3.0)),
                }
            })
            .collect()
    }

    fn chunks(points: &[Point], size: usize) -> Vec<Chunk> {
        points
            .chunks(size)
            .map(|c| {
                let ts = c.iter().map(|p| p.ts).collect();
                match c[0].value {
                    _ if c.iter().any(|p| p.quality != Quality::Good) => Chunk::Points(c.to_vec()),
                    Value::Long(_) if c.iter().all(|p| matches!(p.value, Value::Long(_))) => {
                        Chunk::Longs(ts, c.iter().map(|p| if let Value::Long(v) = p.value { v } else { 0 }).collect())
                    }
                    Value::Double(_) if c.iter().all(|p| matches!(p.value, Value::Double(_))) => {
                        Chunk::Doubles(ts, c.iter().map(|p| p.value.as_f64()).collect())
                    }
                    _ => Chunk::Points(c.to_vec()),
                }
            })
            .collect()
    }

    fn bits(v: Vec<(i64, Value)>) -> Vec<(i64, String, u64)> {
        v.into_iter().map(|(t, v)| (t, format!("{v:?}"), v.as_f64().to_bits())).collect()
    }

    #[test]
    fn same_as_collecting_first() {
        let tz = parse_tz(Some("Europe/Berlin")).unwrap();
        for kind in 0..4 {
            let pts = points(kind);
            let start = pts[0].ts - 5_000;
            let good: Vec<(i64, Value)> =
                pts.iter().filter(|p| p.quality != Quality::Bad).map(|p| (p.ts, p.value.clone())).collect();
            for name in RANGE {
                for (value, unit) in [(1, "milliseconds"), (7, "minutes"), (1, "days"), (1, "months"), (5, "years")] {
                    for align in ["none", "align_start_time", "align_end_time"] {
                        let spec: AggregatorSpec = serde_json::from_value(json!({
                            "name": name, "percentile": 0.9, "sampling": {"value": value, "unit": unit}, align: true
                        }))
                        .unwrap();
                        let agg = Aggregator::parse(&spec, &tz).unwrap();
                        let want = bits(agg.apply(&good, start, i64::MAX));
                        for size in [1, 13, 5000] {
                            let mut f = Fold::new(&agg, start).unwrap();
                            chunks(&pts, size).into_iter().for_each(|c| f.push(c));
                            assert_eq!(f.read, 5000);
                            assert_eq!(bits(f.finish()), want, "{kind} {name} {value} {unit} {align} {size}");
                        }
                    }
                }
            }
        }
    }
}
