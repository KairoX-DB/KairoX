//! Reading long ranges without holding them in memory.
//!
//! [`PointStore::scan_stream`](crate::PointStore::scan_stream) hands out each
//! series as a stream of [`Chunk`]s in time order, so an aggregate over years
//! of data needs memory for a few chunks, not for every point. Chunks of
//! plain numbers are kept as columns: 16 bytes a point.

use futures::StreamExt;
use futures::stream::{self, BoxStream};
use kairox_core::{Point, Result, Tags, Timestamp, Value};
use std::collections::BTreeMap;

/// Points of one series, sorted by time, never empty.
#[derive(Debug, Clone, PartialEq)]
pub enum Chunk {
    /// Longs of good quality without server timestamps.
    Longs(Vec<Timestamp>, Vec<i64>),
    /// Doubles of good quality without server timestamps.
    Doubles(Vec<Timestamp>, Vec<f64>),
    /// Anything else.
    Points(Vec<Point>),
}

impl Chunk {
    pub fn len(&self) -> usize {
        match self {
            Chunk::Longs(ts, _) | Chunk::Doubles(ts, _) => ts.len(),
            Chunk::Points(p) => p.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// First and last timestamp; `None` when empty.
    fn span(&self) -> Option<(Timestamp, Timestamp)> {
        match self {
            Chunk::Longs(ts, _) | Chunk::Doubles(ts, _) => Some((*ts.first()?, *ts.last()?)),
            Chunk::Points(p) => Some((p.first()?.ts, p.last()?.ts)),
        }
    }

    /// Drop the points outside `[from, to]`.
    pub fn clip(&mut self, from: Timestamp, to: Timestamp) {
        fn cut<T>(v: &mut Vec<T>, lo: usize, hi: usize) {
            v.truncate(hi);
            v.drain(..lo.min(hi));
        }
        match self.span() {
            Some((first, last)) if first < from || last > to => {}
            _ => return,
        }
        match self {
            Chunk::Longs(ts, v) => {
                let (lo, hi) = (ts.partition_point(|t| *t < from), ts.partition_point(|t| *t <= to));
                cut(ts, lo, hi);
                cut(v, lo, hi);
            }
            Chunk::Doubles(ts, v) => {
                let (lo, hi) = (ts.partition_point(|t| *t < from), ts.partition_point(|t| *t <= to));
                cut(ts, lo, hi);
                cut(v, lo, hi);
            }
            Chunk::Points(p) => p.retain(|p| p.ts >= from && p.ts <= to),
        }
    }

    pub fn into_points(self) -> Vec<Point> {
        match self {
            Chunk::Longs(ts, v) => ts.into_iter().zip(v).map(|(t, v)| Point::new(t, Value::Long(v))).collect(),
            Chunk::Doubles(ts, v) => ts.into_iter().zip(v).map(|(t, v)| Point::new(t, Value::Double(v))).collect(),
            Chunk::Points(p) => p,
        }
    }
}

/// One series of a streamed read. It may turn out to have no points.
///
/// Streams of one read share a budget of chunks in flight, so poll them side
/// by side or one after the other; do not hold one back until another ends.
pub struct SeriesStream<'a> {
    pub tags: Tags,
    /// Runs of chunks; every chunk is later than the ones before it.
    pub chunks: BoxStream<'a, Result<Vec<Chunk>>>,
}

/// Which point stays when a stored and an added one share a timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wins {
    Stored,
    Added,
}

/// Points waiting to be merged into later chunks.
struct Overlay {
    points: std::iter::Peekable<std::vec::IntoIter<Point>>,
    wins: Wins,
}

impl Overlay {
    fn new(points: Vec<Point>, wins: Wins) -> Self {
        Overlay { points: points.into_iter().peekable(), wins }
    }

    fn take_while(&mut self, keep: impl Fn(Timestamp) -> bool) -> Vec<Point> {
        std::iter::from_fn(|| self.points.next_if(|p| keep(p.ts))).collect()
    }

    fn apply(&mut self, chunks: Vec<Chunk>) -> Vec<Chunk> {
        let mut out = Vec::with_capacity(chunks.len());
        for c in chunks {
            let Some((first, last)) = c.span() else { continue };
            let before = self.take_while(|t| t < first);
            if !before.is_empty() {
                out.push(Chunk::Points(before));
            }
            let inside = self.take_while(|t| t <= last);
            out.push(if inside.is_empty() { c } else { Chunk::Points(merge(c.into_points(), inside, self.wins)) });
        }
        out
    }

    fn rest(&mut self) -> Vec<Chunk> {
        let rest: Vec<Point> = self.points.by_ref().collect();
        if rest.is_empty() { Vec::new() } else { vec![Chunk::Points(rest)] }
    }
}

/// Join two lists sorted by time into one without repeated timestamps.
fn merge(stored: Vec<Point>, added: Vec<Point>, wins: Wins) -> Vec<Point> {
    let mut out = Vec::with_capacity(stored.len() + added.len());
    let mut added = added.into_iter().peekable();
    for p in stored {
        while let Some(q) = added.next_if(|q| q.ts < p.ts) {
            out.push(q);
        }
        match added.next_if(|q| q.ts == p.ts) {
            Some(q) if wins == Wins::Added => out.push(q),
            _ => out.push(p),
        }
    }
    out.extend(added);
    out
}

/// Merge `added` points (sorted by time) into chunks of the same series.
pub fn overlay(chunks: Vec<Chunk>, added: Vec<Point>, wins: Wins) -> Vec<Chunk> {
    if added.is_empty() {
        return chunks;
    }
    let mut o = Overlay::new(added, wins);
    let mut out = o.apply(chunks);
    out.extend(o.rest());
    out
}

/// Merge `added` points (sorted by time, per series) into streams sorted by
/// tags; a series only `added` has becomes a stream of its own.
pub fn overlay_streams<'a>(
    streams: Vec<SeriesStream<'a>>,
    mut added: BTreeMap<Tags, Vec<Point>>,
    wins: Wins,
) -> Vec<SeriesStream<'a>> {
    let mut out: Vec<SeriesStream<'a>> = streams
        .into_iter()
        .map(|s| match added.remove(&s.tags) {
            None => s,
            Some(points) => {
                let state = Some((s.chunks, Overlay::new(points, wins)));
                let chunks = stream::unfold(state, |state| async move {
                    let (mut chunks, mut o) = state?;
                    match chunks.next().await {
                        Some(Ok(c)) => Some((Ok(o.apply(c)), Some((chunks, o)))),
                        Some(Err(e)) => Some((Err(e), None)),
                        None => Some((Ok(o.rest()), None)),
                    }
                });
                SeriesStream { tags: s.tags, chunks: chunks.boxed() }
            }
        })
        .collect();
    out.extend(added.into_iter().map(|(tags, points)| SeriesStream {
        tags,
        chunks: stream::iter([Ok(overlay(Vec::new(), points, wins))]).boxed(),
    }));
    out.sort_by(|a, b| a.tags.cmp(&b.tags));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::TryStreamExt;

    fn p(ts: i64, v: i64) -> Point {
        Point::new(ts, Value::Long(v))
    }

    fn chunks() -> Vec<Chunk> {
        vec![Chunk::Longs(vec![10, 20, 30], vec![1, 2, 3]), Chunk::Doubles(vec![50, 60], vec![5.0, 6.0])]
    }

    fn flat(c: Vec<Chunk>) -> Vec<Point> {
        c.into_iter().flat_map(Chunk::into_points).collect()
    }

    #[test]
    fn clip_keeps_the_range() {
        let clip = |from, to| {
            let mut c = Chunk::Longs(vec![10, 20, 30], vec![1, 2, 3]);
            c.clip(from, to);
            c.into_points().into_iter().map(|p| p.ts).collect::<Vec<_>>()
        };
        assert_eq!(clip(0, 100), [10, 20, 30]);
        assert_eq!(clip(11, 30), [20, 30]);
        assert_eq!(clip(10, 29), [10, 20]);
        assert!(clip(11, 19).is_empty());
        assert!(clip(40, 50).is_empty());
        assert!(clip(0, 5).is_empty());
    }

    #[test]
    fn overlay_merges_in_time_order() {
        let added = vec![p(5, 90), p(20, 91), p(25, 92), p(40, 93), p(70, 94)];
        let ts = [5, 10, 20, 25, 30, 40, 50, 60, 70];
        for wins in [Wins::Added, Wins::Stored] {
            let got = flat(overlay(chunks(), added.clone(), wins));
            assert_eq!(got.iter().map(|p| p.ts).collect::<Vec<_>>(), ts);
            assert_eq!(got[2].value, Value::Long(if wins == Wins::Added { 91 } else { 2 }));
        }
        assert_eq!(overlay(chunks(), vec![], Wins::Added), chunks(), "nothing added: columns stay columns");
    }

    #[tokio::test]
    async fn overlay_streams_adds_points_and_series() {
        let tags = |h: &str| -> Tags { [("h".to_string(), h.to_string())].into() };
        let s =
            SeriesStream { tags: tags("b"), chunks: stream::iter(chunks().into_iter().map(|c| Ok(vec![c]))).boxed() };
        let added = [(tags("a"), vec![p(1, 1)]), (tags("b"), vec![p(40, 4), p(70, 7)])].into();
        let mut got = Vec::new();
        for s in overlay_streams(vec![s], added, Wins::Added) {
            let c: Vec<Vec<Chunk>> = s.chunks.try_collect().await.unwrap();
            got.push((s.tags, flat(c.concat()).into_iter().map(|p| p.ts).collect::<Vec<_>>()));
        }
        assert_eq!(got, [(tags("a"), vec![1]), (tags("b"), vec![10, 20, 30, 40, 50, 60, 70])]);
    }
}
