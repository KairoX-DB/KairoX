//! Query cache: KairosDB's `cache_time`.
//!
//! A query that sets `cache_time` (seconds) stores the points it read, per
//! metric, under a key made of the metric name, the start and end as written
//! in the query (so `start_relative: 4 hours` is the same key half an hour
//! later, as in KairosDB), the time zone and the tag filter. A later query
//! with the same key and `cache_time` of at least the entry's age reuses
//! those points instead of reading storage. `cache_time: 0` always reads
//! storage and refreshes the entry. Aggregators, group by and limits are not
//! part of the key: they run on the cached points every time.
//!
//! As in KairosDB, cached points are not updated by later writes; that is the
//! trade `cache_time` asks for. Deleting points or a metric drops its entries.
//!
//! The cache is held in memory and bounded by a total number of points; the
//! oldest entries go first. A single read larger than the bound is not cached.

use kairox_storage::{SeriesData, TagFilter};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub metric: String,
    /// Start, end and time zone as written in the query.
    pub range: String,
    pub filter: TagFilter,
}

struct Entry {
    at: i64,
    data: Arc<Vec<SeriesData>>,
    points: usize,
}

#[derive(Default)]
struct Inner {
    map: HashMap<CacheKey, Entry>,
    /// Insertion order, for eviction: (key, time it was stored).
    order: VecDeque<(CacheKey, i64)>,
    points: usize,
}

/// Counters for `/api/v1/stats` and `/metrics`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CacheStats {
    pub entries: usize,
    pub points: usize,
    pub hits: u64,
    pub misses: u64,
}

pub struct QueryCache {
    max_points: usize,
    inner: Mutex<Inner>,
    hits: std::sync::atomic::AtomicU64,
    misses: std::sync::atomic::AtomicU64,
}

impl QueryCache {
    /// A cache holding at most `max_points` points in all; 0 disables it.
    pub fn new(max_points: usize) -> Self {
        QueryCache { max_points, inner: Mutex::default(), hits: Default::default(), misses: Default::default() }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The cached points for `key` if stored no more than `max_age_ms` before
    /// `now`. A `max_age_ms` of 0 (`cache_time: 0`) never hits.
    pub fn get(&self, key: &CacheKey, now: i64, max_age_ms: i64) -> Option<Arc<Vec<SeriesData>>> {
        use std::sync::atomic::Ordering::Relaxed;
        let hit = (max_age_ms > 0)
            .then(|| self.lock().map.get(key).filter(|e| now - e.at <= max_age_ms).map(|e| e.data.clone()))
            .flatten();
        if hit.is_some() { &self.hits } else { &self.misses }.fetch_add(1, Relaxed);
        hit
    }

    pub fn put(&self, key: CacheKey, now: i64, data: Arc<Vec<SeriesData>>) {
        let points: usize = data.iter().map(|s| s.points.len()).sum();
        if points > self.max_points {
            return;
        }
        let mut g = self.lock();
        let inner = &mut *g;
        if let Some(old) = inner.map.insert(key.clone(), Entry { at: now, data, points }) {
            inner.points -= old.points;
        }
        inner.points += points;
        inner.order.push_back((key, now));
        while inner.points > self.max_points {
            let Some((k, at)) = inner.order.pop_front() else { break };
            // Skip order records of entries replaced or removed since.
            if inner.map.get(&k).is_some_and(|e| e.at == at)
                && let Some(e) = inner.map.remove(&k)
            {
                inner.points -= e.points;
            }
        }
        // Keep the order queue from growing without bound under rewrites.
        if inner.order.len() > 2 * inner.map.len() + 64 {
            let map = &inner.map;
            inner.order.retain(|(k, at)| map.get(k).is_some_and(|e| e.at == *at));
        }
    }

    /// Drop one entry: storage was read anew without collecting the points.
    pub fn remove(&self, key: &CacheKey) {
        let mut g = self.lock();
        if let Some(e) = g.map.remove(key) {
            g.points -= e.points;
        }
    }

    /// Drop every entry of `metric` (after a delete).
    pub fn invalidate(&self, metric: &str) {
        let mut g = self.lock();
        let inner = &mut *g;
        let mut freed = 0;
        inner.map.retain(|k, e| {
            let keep = k.metric != metric;
            if !keep {
                freed += e.points;
            }
            keep
        });
        inner.points -= freed;
    }

    pub fn stats(&self) -> CacheStats {
        use std::sync::atomic::Ordering::Relaxed;
        let g = self.lock();
        CacheStats {
            entries: g.map.len(),
            points: g.points,
            hits: self.hits.load(Relaxed),
            misses: self.misses.load(Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairox_core::{Point, Tags, Value};

    fn key(m: &str) -> CacheKey {
        CacheKey { metric: m.into(), range: "r".into(), filter: TagFilter::all() }
    }
    fn data(n: usize) -> Arc<Vec<SeriesData>> {
        let points = (0..n as i64).map(|ts| Point::new(ts, Value::Double(1.0))).collect();
        Arc::new(vec![SeriesData { tags: Tags::new(), points }])
    }

    #[test]
    fn age_bound_and_refresh() {
        let c = QueryCache::new(100);
        assert!(c.get(&key("a"), 0, 1000).is_none());
        c.put(key("a"), 0, data(3));
        assert_eq!(c.get(&key("a"), 1000, 1000).unwrap()[0].points.len(), 3);
        assert!(c.get(&key("a"), 1001, 1000).is_none(), "older than cache_time");
        c.put(key("a"), 2000, data(5));
        assert!(c.get(&key("a"), 2000, 0).is_none(), "cache_time 0 always reads storage");
        assert_eq!(c.get(&key("a"), 2000, 1).unwrap()[0].points.len(), 5);
        assert_eq!(c.stats().points, 5);
        assert_eq!((c.stats().hits, c.stats().misses), (2, 3));
    }

    #[test]
    fn bounded_by_points_oldest_first() {
        let c = QueryCache::new(10);
        c.put(key("a"), 1, data(4));
        c.put(key("b"), 2, data(4));
        c.put(key("c"), 3, data(4)); // 12 > 10: "a" goes
        assert!(c.get(&key("a"), 3, 100).is_none());
        assert!(c.get(&key("b"), 3, 100).is_some() && c.get(&key("c"), 3, 100).is_some());
        assert_eq!(c.stats().points, 8);
        c.put(key("big"), 4, data(11));
        assert!(c.get(&key("big"), 4, 100).is_none(), "larger than the whole cache");
        // Rewriting one key many times keeps the bookkeeping small and right.
        for t in 5..500 {
            c.put(key("b"), t, data(4));
        }
        assert_eq!(c.stats().points, 8);
        assert!(c.lock().order.len() < 100);
        c.invalidate("b");
        assert_eq!(c.stats(), CacheStats { entries: 1, points: 4, ..c.stats() });
        assert_eq!(QueryCache::new(0).stats().entries, 0);
        let off = QueryCache::new(0);
        off.put(key("a"), 0, data(1));
        assert!(off.get(&key("a"), 0, 100).is_none(), "max_points 0 disables the cache");
    }
}
