//! Lossy compression at ingest: deadband and swinging door.
//!
//! Plant signals are sampled far more often than they change. A rule on a
//! metric (or on every metric under a prefix, `plant1.*`) drops the values
//! that add nothing within an error band the engineer chooses:
//!
//! - **Deadband**: a value is stored only when it differs from the last
//!   stored value by more than `deviation`. Read it back as steps: every
//!   dropped value is within `deviation` of the stored value before it.
//! - **Swinging door**: a value is stored only when a straight line from the
//!   last stored value can no longer pass within `deviation` of every value
//!   since. Read it back by linear interpolation: every dropped value is
//!   within `deviation` of the line between the stored values around it.
//!   This is the strict form of the swinging door test (each kept candidate
//!   lies inside the door of the values before it), so the bound holds
//!   exactly, not only within twice the deviation as in the textbook form.
//!
//! Both store a value anyway when `max_interval_ms` has passed since the
//! last stored one, when its quality differs from the value before it, and
//! for the first value of a series. Text and boolean values, and values
//! that arrive out of order, are stored unchanged.
//!
//! The swinging door keeps the newest value of each series in memory until
//! the next value shows whether it is needed ("held"). [`Compressor::flush_due`]
//! stores held values that waited longer than the hold time, and
//! [`Compressor::flush_all`] stores every held value (shutdown, rule
//! changes). A crash loses at most the held value of each series. Queries
//! add held values to what storage returns ([`Compressor::held`]), so the
//! newest reading shows at once although it is not stored yet.
//!
//! State is per node: route a series through one ingest node for the best
//! ratio. Compression applies to the write API and connectors, not to
//! imports, roll-ups or corrections, which store exactly what they are given.

use kairox_core::{Point, Quality, Tags, Timestamp, Value, WriteBatch};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, RwLock};

/// The metric with one point per event. Never compressed: its value is
/// always 1, so a rule for `*` would drop nearly every event.
pub const EVENTS_METRIC: &str = "events";

/// How a rule compresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Deadband,
    SwingingDoor,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Deadband => "deadband",
            Mode::SwingingDoor => "swinging_door",
        }
    }
}

/// Compression of one metric, or of every metric under a prefix.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// A metric name, or a prefix ending in `*` (`plant1.*`). The longest
    /// matching rule wins.
    pub metric: String,
    pub mode: Mode,
    /// The error band, in the metric's own unit. 0 drops only exact repeats
    /// (deadband) or points exactly on a line (swinging door).
    pub deviation: f64,
    /// Store a value at least this often (milliseconds of data time), even
    /// when it is inside the band. 0: no limit.
    #[serde(default)]
    pub max_interval_ms: i64,
    /// Free text: why the band was chosen.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

/// Longest rule name, in bytes.
pub const MAX_RULE_NAME: usize = 1024;

impl Rule {
    pub fn validate(&self) -> Result<(), String> {
        let m = self.metric.trim_end_matches('*');
        if self.metric.is_empty() || self.metric == "*" {
            return Err("metric may not be empty or only *".into());
        }
        if self.metric.len() > MAX_RULE_NAME {
            return Err(format!("metric may be at most {MAX_RULE_NAME} bytes"));
        }
        if m.contains('*') || self.metric.matches('*').count() > 1 {
            return Err("* is allowed only once, at the end of the metric (a prefix)".into());
        }
        if m.starts_with("_kairox.") {
            return Err("KairoX's own metrics are never compressed".into());
        }
        if !self.deviation.is_finite() || self.deviation < 0.0 {
            return Err("deviation must be a number of at least 0".into());
        }
        if self.max_interval_ms < 0 {
            return Err("max_interval_ms must be at least 0".into());
        }
        if self.note.len() > 4096 {
            return Err("note may be at most 4096 bytes".into());
        }
        Ok(())
    }

    /// The prefix of a prefix rule.
    pub fn prefix(&self) -> Option<&str> {
        self.metric.strip_suffix('*')
    }
}

/// The rules in force, indexed for lookup on every write.
#[derive(Debug, Default)]
struct Rules {
    exact: HashMap<String, Rule>,
    /// Longest prefix first.
    prefixes: Vec<(String, Rule)>,
}

impl Rules {
    fn new(list: &[Rule]) -> Rules {
        let mut r = Rules::default();
        for rule in list {
            match rule.prefix() {
                Some(p) => r.prefixes.push((p.to_string(), rule.clone())),
                None => {
                    r.exact.insert(rule.metric.clone(), rule.clone());
                }
            }
        }
        r.prefixes.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
        r
    }

    fn find(&self, metric: &str) -> Option<&Rule> {
        if metric.starts_with("_kairox.") {
            return None;
        }
        self.exact.get(metric).or_else(|| self.prefixes.iter().find(|(p, _)| metric.starts_with(p)).map(|(_, r)| r))
    }

    fn is_empty(&self) -> bool {
        self.exact.is_empty() && self.prefixes.is_empty()
    }
}

/// Where a series stands.
#[derive(Debug, Clone)]
struct State {
    name: String,
    tags: Tags,
    /// The last stored value: time, number, quality.
    stored: (Timestamp, f64),
    quality: Quality,
    /// Newest value seen (stored or held).
    last_ts: Timestamp,
    /// Swinging door: the newest value, not stored yet, and when (wall
    /// clock) it started waiting.
    held: Option<(Point, i64)>,
    /// Swinging door: slopes from `stored` every value since must allow.
    lo: f64,
    hi: f64,
    /// Wall clock of the last value, for idle eviction.
    seen: i64,
}

fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Long(x) => Some(*x as f64),
        Value::Double(x) => Some(*x),
        _ => None,
    }
}

impl State {
    fn start(name: &str, tags: &Tags, p: &Point, x: f64, now: i64) -> State {
        State {
            name: name.to_string(),
            tags: tags.clone(),
            stored: (p.ts, x),
            quality: p.quality,
            last_ts: p.ts,
            held: None,
            lo: f64::NEG_INFINITY,
            hi: f64::INFINITY,
            seen: now,
        }
    }

    /// Store the held value: it becomes the new start of the door.
    fn release(&mut self, out: &mut Vec<Point>) {
        if let Some((h, _)) = self.held.take() {
            self.stored = (h.ts, number(&h.value).unwrap_or(0.0));
            self.lo = f64::NEG_INFINITY;
            self.hi = f64::INFINITY;
            out.push(h);
        }
    }

    fn store(&mut self, p: Point, x: f64, out: &mut Vec<Point>) {
        self.stored = (p.ts, x);
        self.quality = p.quality;
        self.last_ts = p.ts;
        self.lo = f64::NEG_INFINITY;
        self.hi = f64::INFINITY;
        out.push(p);
    }

    /// One new value (`p.ts > last_ts`, numeric `x`, same quality).
    fn next(&mut self, rule: &Rule, p: Point, x: f64, now: i64, out: &mut Vec<Point>) {
        let e = rule.deviation;
        let max = rule.max_interval_ms;
        match rule.mode {
            Mode::Deadband => {
                let (ts, v) = self.stored;
                if (x - v).abs() > e || (max > 0 && p.ts - ts >= max) {
                    self.store(p, x, out);
                } else {
                    self.last_ts = p.ts;
                }
            }
            Mode::SwingingDoor => {
                if max > 0 && p.ts - self.stored.0 >= max {
                    self.release(out);
                    if p.ts - self.stored.0 >= max {
                        self.store(p, x, out);
                        return;
                    }
                }
                let (ts, v) = self.stored;
                let dt = (p.ts - ts) as f64;
                let slope = (x - v) / dt;
                if self.held.is_some() && !(self.lo <= slope && slope <= self.hi) {
                    // The line to this value misses a value since the last
                    // stored one: store the held value and restart there.
                    self.release(out);
                }
                let (ts, v) = self.stored;
                let dt = (p.ts - ts) as f64;
                self.lo = self.lo.max((x - e - v) / dt);
                self.hi = self.hi.min((x + e - v) / dt);
                self.last_ts = p.ts;
                self.held = Some((p, now));
            }
        }
    }
}

/// Points in and out of one rule's metrics since the server started.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    /// Values received.
    pub received: u64,
    /// Values stored (a held value counts when it is stored).
    pub stored: u64,
}

/// What [`Compressor::stats`] reports.
#[derive(Debug, Clone, Serialize)]
pub struct Stats {
    pub enabled: bool,
    pub received: u64,
    pub stored: u64,
    /// Values waiting in memory (swinging door).
    pub held: u64,
    /// Series with compression state.
    pub series: u64,
    /// Values passed through unchanged because the series limit was reached.
    pub untracked: u64,
    /// Per metric, sorted by name.
    pub metrics: Vec<(String, Counts)>,
}

const SHARDS: usize = 64;
/// Series with no value for this long lose their state (and start again).
pub const IDLE_MS: i64 = 3_600_000;

/// Applies the rules to incoming batches. Cheap when there are no rules.
pub struct Compressor {
    enabled: AtomicBool,
    any_rule: AtomicBool,
    rules: RwLock<Rules>,
    shards: Vec<Mutex<HashMap<Arc<str>, State>>>,
    /// Keys of the series with state, by metric. Locked after a shard, never before one.
    by_metric: Mutex<HashMap<String, HashSet<Arc<str>>>>,
    hasher: std::collections::hash_map::RandomState,
    series: AtomicUsize,
    max_series: AtomicUsize,
    held: AtomicUsize,
    untracked: AtomicU64,
    received: AtomicU64,
    stored: AtomicU64,
    counts: Mutex<HashMap<String, Counts>>,
}

impl Default for Compressor {
    fn default() -> Self {
        Compressor::new(1_000_000)
    }
}

/// The key of a series: name and tags with separators that cannot appear
/// twice in a row in valid names.
fn series_key(name: &str, tags: &Tags) -> String {
    let mut k = String::with_capacity(name.len() + tags.len() * 16);
    k.push_str(name);
    for (n, v) in tags {
        k.push('\u{1}');
        k.push_str(n);
        k.push('\u{2}');
        k.push_str(v);
    }
    k
}

impl Compressor {
    pub fn new(max_series: usize) -> Compressor {
        Compressor {
            enabled: AtomicBool::new(true),
            any_rule: AtomicBool::new(false),
            rules: RwLock::new(Rules::default()),
            shards: (0..SHARDS).map(|_| Mutex::new(HashMap::new())).collect(),
            by_metric: Mutex::new(HashMap::new()),
            hasher: Default::default(),
            series: AtomicUsize::new(0),
            max_series: AtomicUsize::new(max_series),
            held: AtomicUsize::new(0),
            untracked: AtomicU64::new(0),
            received: AtomicU64::new(0),
            stored: AtomicU64::new(0),
            counts: Mutex::new(HashMap::new()),
        }
    }

    pub fn set_max_series(&self, n: usize) {
        self.max_series.store(n, Relaxed);
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Relaxed)
    }

    /// Turn compression on or off. Off stores held values first (returned).
    pub fn set_enabled(&self, on: bool) -> Vec<WriteBatch> {
        self.enabled.store(on, Relaxed);
        if on { Vec::new() } else { self.flush_all() }
    }

    /// Replace the rules. Held values are stored first (returned) and
    /// every series starts again under the new rules.
    pub fn set_rules(&self, list: &[Rule]) -> Vec<WriteBatch> {
        let rules = Rules::new(list);
        let any = !rules.is_empty();
        let out = {
            let mut w = self.rules.write().unwrap_or_else(|e| e.into_inner());
            let out = self.drain(|s| s.held.is_some(), |_| true);
            *w = rules;
            out
        };
        self.any_rule.store(any, Relaxed);
        out
    }

    /// The rule that applies to `metric`, if any.
    pub fn rule_for(&self, metric: &str) -> Option<Rule> {
        self.rules.read().unwrap_or_else(|e| e.into_inner()).find(metric).cloned()
    }

    fn shard(&self, key: &str) -> &Mutex<HashMap<Arc<str>, State>> {
        &self.shards[(self.hasher.hash_one(key) as usize) % SHARDS]
    }

    /// Compress `batches` in place (`now`: wall clock, ms). Batches left
    /// with no points are removed. Counts are kept per metric name.
    pub fn apply(&self, batches: &mut Vec<WriteBatch>, now: i64) {
        if !self.any_rule.load(Relaxed) || !self.enabled.load(Relaxed) {
            return;
        }
        let rules = self.rules.read().unwrap_or_else(|e| e.into_inner());
        let mut per_metric: HashMap<String, Counts> = HashMap::new();
        let mut touched = false;
        for b in batches.iter_mut() {
            if b.name == EVENTS_METRIC {
                continue;
            }
            let Some(rule) = rules.find(&b.name) else { continue };
            touched = true;
            let received = b.points.len() as u64;
            let points = std::mem::take(&mut b.points);
            b.points = self.series(rule, &b.name, &b.tags, points, now);
            let c = per_metric.entry(b.name.clone()).or_default();
            c.received += received;
            c.stored += b.points.len() as u64;
        }
        drop(rules);
        if !touched {
            return;
        }
        batches.retain(|b| !b.points.is_empty());
        let mut counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        for (k, c) in per_metric {
            self.received.fetch_add(c.received, Relaxed);
            self.stored.fetch_add(c.stored, Relaxed);
            let e = counts.entry(k).or_default();
            e.received += c.received;
            e.stored += c.stored;
        }
    }

    fn series(&self, rule: &Rule, name: &str, tags: &Tags, mut points: Vec<Point>, now: i64) -> Vec<Point> {
        if !points.is_sorted_by_key(|p| p.ts) {
            points.sort_by_key(|p| p.ts);
        }
        let key = series_key(name, tags);
        let mut shard = self.shard(&key).lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::with_capacity(points.len().min(16));
        let (key, mut state): (Arc<str>, _) = match shard.remove_entry(key.as_str()) {
            Some((k, s)) => (k, Some(s)),
            None => (key.into(), None),
        };
        let had = state.is_some();
        let held_before = state.as_ref().is_some_and(|s| s.held.is_some());
        if !had && self.series.load(Relaxed) >= self.max_series.load(Relaxed) {
            self.untracked.fetch_add(points.len() as u64, Relaxed);
            return points;
        }
        for p in points {
            let Some(x) = number(&p.value) else {
                // Text and booleans: stored as they come; start again after.
                if let Some(s) = state.as_mut() {
                    s.release(&mut out);
                }
                state = None;
                out.push(p);
                continue;
            };
            match state.as_mut() {
                Some(s) if p.ts > s.last_ts && p.quality == s.quality => {
                    s.seen = now;
                    s.next(rule, p, x, now, &mut out);
                }
                Some(s) => {
                    // Out of order, a repeat of a timestamp, or a quality
                    // change: store as is and start again from it.
                    s.release(&mut out);
                    let seen = State::start(name, tags, &p, x, now);
                    out.push(p);
                    *s = seen;
                }
                None => {
                    state = Some(State::start(name, tags, &p, x, now));
                    out.push(p);
                }
            }
        }
        let held_after = state.as_ref().is_some_and(|s| s.held.is_some());
        match (held_before, held_after) {
            (false, true) => {
                self.held.fetch_add(1, Relaxed);
            }
            (true, false) => {
                self.held.fetch_sub(1, Relaxed);
            }
            _ => {}
        }
        match (had, state) {
            (_, Some(s)) => {
                if !had {
                    self.series.fetch_add(1, Relaxed);
                    let mut index = self.by_metric.lock().unwrap_or_else(|e| e.into_inner());
                    index.entry(name.to_string()).or_default().insert(key.clone());
                }
                shard.insert(key, s);
            }
            (true, None) => self.forgotten(name, &key),
            (false, None) => {}
        }
        // A released held value may come before values out of order.
        if !out.is_sorted_by_key(|p| p.ts) {
            out.sort_by_key(|p| p.ts);
        }
        out
    }

    /// Store held values that waited at least `hold_ms` (wall clock), and
    /// forget idle series. Returns the batches to write.
    pub fn flush_due(&self, now: i64, hold_ms: i64) -> Vec<WriteBatch> {
        self.drain(|s| s.held.as_ref().is_some_and(|(_, since)| now - since >= hold_ms), |s| now - s.seen >= IDLE_MS)
    }

    /// Store every held value. Returns the batches to write.
    pub fn flush_all(&self) -> Vec<WriteBatch> {
        self.drain(|s| s.held.is_some(), |_| false)
    }

    fn drain(&self, release: impl Fn(&State) -> bool, forget: impl Fn(&State) -> bool) -> Vec<WriteBatch> {
        let mut out = Vec::new();
        let mut per_metric: HashMap<String, u64> = HashMap::new();
        for shard in &self.shards {
            let mut shard = shard.lock().unwrap_or_else(|e| e.into_inner());
            shard.retain(|key, s| {
                if release(s) {
                    let mut points = Vec::with_capacity(1);
                    s.release(&mut points);
                    self.held.fetch_sub(1, Relaxed);
                    *per_metric.entry(s.name.clone()).or_default() += 1;
                    out.push(WriteBatch { name: s.name.clone(), tags: s.tags.clone(), points });
                }
                let keep = s.held.is_some() || !forget(s);
                if !keep {
                    self.forgotten(&s.name, key);
                }
                keep
            });
        }
        if !per_metric.is_empty() {
            let mut counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
            for (name, n) in per_metric {
                self.stored.fetch_add(n, Relaxed);
                counts.entry(name).or_default().stored += n;
            }
        }
        out
    }

    /// Bookkeeping for a series whose state was dropped.
    fn forgotten(&self, name: &str, key: &str) {
        self.series.fetch_sub(1, Relaxed);
        let mut index = self.by_metric.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(keys) = index.get_mut(name) {
            keys.remove(key);
            if keys.is_empty() {
                index.remove(name);
            }
        }
    }

    fn keys_of(&self, metric: &str) -> Vec<Arc<str>> {
        let index = self.by_metric.lock().unwrap_or_else(|e| e.into_inner());
        index.get(metric).map(|k| k.iter().cloned().collect()).unwrap_or_default()
    }

    /// The held values of `metric` in `[start, end]`, of the series `wanted`
    /// passes: the newest readings, which storage does not have yet. They
    /// stay held.
    pub fn held(
        &self,
        metric: &str,
        start: Timestamp,
        end: Timestamp,
        wanted: impl Fn(&Tags) -> bool,
    ) -> Vec<WriteBatch> {
        if self.held.load(Relaxed) == 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        for key in self.keys_of(metric) {
            let shard = self.shard(&key).lock().unwrap_or_else(|e| e.into_inner());
            let Some(s) = shard.get(&key) else { continue };
            if let Some((p, _)) = &s.held
                && (start..=end).contains(&p.ts)
                && wanted(&s.tags)
            {
                out.push(WriteBatch { name: s.name.clone(), tags: s.tags.clone(), points: vec![p.clone()] });
            }
        }
        out
    }

    /// The points of `metric` in `[start, end]` of the `wanted` series are
    /// being deleted: drop their held values, and start series again whose
    /// newest value is deleted, so the next value is stored.
    pub fn discard(&self, metric: &str, start: Timestamp, end: Timestamp, wanted: impl Fn(&Tags) -> bool) {
        for key in self.keys_of(metric) {
            let mut shard = self.shard(&key).lock().unwrap_or_else(|e| e.into_inner());
            let Some(s) = shard.get(&key) else { continue };
            let newest = s.held.as_ref().map_or(s.stored.0, |(p, _)| p.ts);
            if !(start..=end).contains(&newest) || !wanted(&s.tags) {
                continue;
            }
            if s.held.is_some() {
                self.held.fetch_sub(1, Relaxed);
            }
            shard.remove(&key);
            self.forgotten(metric, &key);
        }
    }

    pub fn stats(&self) -> Stats {
        let mut metrics: Vec<(String, Counts)> =
            self.counts.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(k, v)| (k.clone(), *v)).collect();
        metrics.sort_by(|a, b| a.0.cmp(&b.0));
        Stats {
            enabled: self.enabled(),
            received: self.received.load(Relaxed),
            stored: self.stored.load(Relaxed),
            held: self.held.load(Relaxed) as u64,
            series: self.series.load(Relaxed) as u64,
            untracked: self.untracked.load(Relaxed),
            metrics,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(mode: Mode, deviation: f64, max: i64) -> Rule {
        Rule { metric: "m".into(), mode, deviation, max_interval_ms: max, note: String::new() }
    }

    fn batch(points: &[(i64, f64)]) -> Vec<WriteBatch> {
        vec![WriteBatch {
            name: "m".into(),
            tags: [("k".to_string(), "v".to_string())].into(),
            points: points.iter().map(|&(t, v)| Point::new(t, Value::Double(v))).collect(),
        }]
    }

    fn run(c: &Compressor, points: &[(i64, f64)]) -> Vec<(i64, f64)> {
        let mut b = batch(points);
        c.apply(&mut b, 0);
        let mut out: Vec<(i64, f64)> =
            b.iter().flat_map(|b| b.points.iter().map(|p| (p.ts, p.value.as_f64()))).collect();
        out.extend(c.flush_all().iter().flat_map(|b| b.points.iter().map(|p| (p.ts, p.value.as_f64()))));
        out
    }

    fn compressor(r: Rule) -> Compressor {
        let c = Compressor::new(1000);
        assert!(c.set_rules(&[r]).is_empty());
        c
    }

    #[test]
    fn events_are_never_compressed() {
        let c = Compressor::new(1000);
        let all = Rule { metric: "*".into(), ..rule(Mode::Deadband, 5.0, 0) };
        assert!(c.set_rules(&[all]).is_empty());
        for (name, kept) in [("m", 1), (EVENTS_METRIC, 3)] {
            let mut b = batch(&[(1, 1.0), (2, 1.0), (3, 1.0)]);
            b[0].name = name.into();
            c.apply(&mut b, 0);
            assert_eq!(b[0].points.len(), kept, "{name}");
        }
    }

    #[test]
    fn no_rules_changes_nothing() {
        let c = Compressor::new(10);
        let mut b = batch(&[(1, 1.0), (2, 1.0)]);
        c.apply(&mut b, 0);
        assert_eq!(b, batch(&[(1, 1.0), (2, 1.0)]));
    }

    #[test]
    fn deadband_keeps_changes_beyond_the_band() {
        let c = compressor(rule(Mode::Deadband, 0.5, 0));
        let out = run(&c, &[(1, 10.0), (2, 10.2), (3, 10.5), (4, 10.6), (5, 9.9), (6, 9.8)]);
        assert_eq!(out, [(1, 10.0), (4, 10.6), (5, 9.9)]);
        let s = c.stats();
        assert_eq!((s.received, s.stored), (6, 3));
        assert_eq!(s.metrics, [("m".to_string(), Counts { received: 6, stored: 3 })]);
    }

    #[test]
    fn deadband_max_interval() {
        let c = compressor(rule(Mode::Deadband, 1.0, 10));
        let out = run(&c, &[(0, 1.0), (5, 1.0), (10, 1.0), (15, 1.0), (25, 1.0)]);
        assert_eq!(out, [(0, 1.0), (10, 1.0), (25, 1.0)]);
    }

    #[test]
    fn swinging_door_drops_points_on_a_line() {
        let c = compressor(rule(Mode::SwingingDoor, 0.1, 0));
        let pts: Vec<(i64, f64)> = (0..100).map(|i| (i, i as f64 * 2.0)).collect();
        assert_eq!(run(&c, &pts), [(0, 0.0), (99, 198.0)]);
    }

    #[test]
    fn swinging_door_keeps_corners() {
        let c = compressor(rule(Mode::SwingingDoor, 0.1, 0));
        // Up for 10, then flat for 10.
        let pts: Vec<(i64, f64)> = (0..=20).map(|i| (i, (i.min(10)) as f64)).collect();
        assert_eq!(run(&c, &pts), [(0, 0.0), (10, 10.0), (20, 10.0)]);
    }

    /// The worked examples of website/src/content/docs/guides/compression.md
    /// and the UI's help (frontend/src/help): change them together.
    #[test]
    fn the_examples_in_the_docs() {
        let kept = |mode, deviation, values: &[f64]| -> Vec<i64> {
            let pts: Vec<(i64, f64)> = values.iter().enumerate().map(|(i, v)| (i as i64, *v)).collect();
            run(&compressor(rule(mode, deviation, 0)), &pts).into_iter().map(|(t, _)| t).collect()
        };
        let oven = [180.0, 180.2, 179.9, 180.1, 180.0, 182.0, 184.1, 186.0, 187.9, 190.0, 190.2, 189.9, 190.1];
        assert_eq!(kept(Mode::SwingingDoor, 0.5, &oven), [0, 4, 9, 12]);
        assert_eq!(kept(Mode::Deadband, 0.5, &oven), [0, 5, 6, 7, 8, 9]);
        let stored = |deviation| {
            (kept(Mode::Deadband, deviation, &oven).len(), kept(Mode::SwingingDoor, deviation, &oven).len())
        };
        assert_eq!([stored(0.0), stored(0.5), stored(2.5)], [(13, 12), (6, 4), (3, 4)]);
        let set_point = [60.0, 60.0, 60.0, 60.0, 75.0, 75.0, 75.0, 75.0, 75.0, 60.0, 60.0, 60.0];
        assert_eq!(kept(Mode::Deadband, 0.5, &set_point), [0, 4, 9]);
        assert_eq!(kept(Mode::SwingingDoor, 0.5, &set_point).len(), 6);
    }

    #[test]
    fn swinging_door_holds_the_newest_value() {
        let c = compressor(rule(Mode::SwingingDoor, 1.0, 0));
        let mut b = batch(&[(0, 0.0), (1, 0.0), (2, 0.0)]);
        c.apply(&mut b, 100);
        assert_eq!(b[0].points.len(), 1, "the first value is stored, the rest held");
        assert_eq!(c.stats().held, 1);
        assert!(c.flush_due(150, 60).is_empty(), "not due yet");
        let due = c.flush_due(160, 60);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].points[0].ts, 2);
        assert_eq!(due[0].tags["k"], "v");
        assert_eq!(c.stats().held, 0);
    }

    #[test]
    fn held_values_can_be_read_and_discarded() {
        let c = compressor(rule(Mode::SwingingDoor, 1.0, 0));
        // A steady ramp: only the first value is stored.
        for i in 0..50 {
            c.apply(&mut batch(&[(i, i as f64)]), i);
        }
        let read = |start, end| c.held("m", start, end, |t| t["k"] == "v");
        assert_eq!(read(0, 100), batch(&[(49, 49.0)]));
        assert_eq!(read(0, 100), batch(&[(49, 49.0)]), "reading leaves it held");
        assert!(read(0, 48).is_empty() && read(50, 100).is_empty(), "outside the range");
        assert!(c.held("m", 0, 100, |_| false).is_empty(), "other series");
        assert!(c.held("other", 0, 100, |_| true).is_empty());

        c.discard("m", 0, 48, |_| true);
        c.discard("m", 0, 100, |_| false);
        assert_eq!(c.stats().held, 1, "not in the deleted range or series");
        c.discard("m", 0, 100, |_| true);
        let s = c.stats();
        assert_eq!((s.held, s.series), (0, 0));
        assert!(c.keys_of("m").is_empty() && c.flush_all().is_empty());
        let mut b = batch(&[(50, 50.0)]);
        c.apply(&mut b, 50);
        assert_eq!(b, batch(&[(50, 50.0)]), "the next value is stored again");
    }

    /// The bound the module promises: every dropped value is within the
    /// deviation of the line between the stored values around it.
    #[test]
    fn swinging_door_error_bound() {
        let mut seed = 0x2545F4914F6CDD1Du64;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        for e in [0.0, 0.05, 0.5, 2.0] {
            let c = compressor(rule(Mode::SwingingDoor, e, 0));
            let mut v = 0.0;
            let mut t = 0;
            let pts: Vec<(i64, f64)> = (0..5000)
                .map(|_| {
                    t += 1 + (rnd() * 5.0) as i64;
                    v += (rnd() - 0.5) * 2.0;
                    (t, (v * 100.0f64).round() / 100.0)
                })
                .collect();
            let kept = run(&c, &pts);
            assert_eq!(kept.first(), pts.first());
            assert_eq!(kept.last(), pts.last());
            assert!(kept.len() < pts.len() || e == 0.0);
            for w in kept.windows(2) {
                let ((t0, v0), (t1, v1)) = (w[0], w[1]);
                for &(t, v) in pts.iter().filter(|(t, _)| *t > t0 && *t < t1) {
                    let line = v0 + (v1 - v0) * (t - t0) as f64 / (t1 - t0) as f64;
                    assert!((v - line).abs() <= e + 1e-9, "e={e}: ({t}, {v}) is {} from the line", (v - line).abs());
                }
            }
        }
    }

    #[test]
    fn deadband_error_bound() {
        let c = compressor(rule(Mode::Deadband, 0.3, 0));
        let pts: Vec<(i64, f64)> = (0..1000).map(|i| (i, ((i as f64) / 17.0).sin())).collect();
        let kept = run(&c, &pts);
        assert!(kept.len() < pts.len() / 2);
        let mut k = kept.iter().peekable();
        let mut cur = *k.next().unwrap();
        for &(t, v) in &pts {
            if let Some(&&n) = k.peek()
                && n.0 == t
            {
                cur = n;
                k.next();
            }
            assert!((v - cur.1).abs() <= 0.3 + 1e-12);
        }
    }

    #[test]
    fn swinging_door_max_interval() {
        let c = compressor(rule(Mode::SwingingDoor, 1.0, 10));
        let pts: Vec<(i64, f64)> = (0..=30).map(|i| (i, 5.0)).collect();
        let kept = run(&c, &pts);
        assert!(kept.windows(2).all(|w| w[1].0 - w[0].0 <= 10), "{kept:?}");
        assert_eq!(kept.last(), Some(&(30, 5.0)));
    }

    #[test]
    fn out_of_order_quality_and_text_pass_through() {
        let c = compressor(rule(Mode::SwingingDoor, 1.0, 0));
        let mut b = batch(&[(10, 1.0), (11, 1.0), (12, 1.0)]);
        b[0].points.push(Point::with_quality(13, Value::Double(1.0), Quality::Bad));
        c.apply(&mut b, 0);
        let ts: Vec<i64> = b[0].points.iter().map(|p| p.ts).collect();
        assert_eq!(ts, [10, 12, 13], "the held value is stored before a quality change");
        let mut late = batch(&[(5, 1.0)]);
        c.apply(&mut late, 0);
        assert_eq!(late[0].points.len(), 1, "out of order: stored as is");
        let mut text = batch(&[]);
        text[0].points.push(Point::new(20, Value::text("on")));
        c.apply(&mut text, 0);
        assert_eq!(text[0].points.len(), 1);
        assert_eq!(c.stats().held, 0);
    }

    #[test]
    fn prefix_rules_and_reserved_metrics() {
        let c = Compressor::new(10);
        let mut a = rule(Mode::Deadband, 1.0, 0);
        a.metric = "plant.*".into();
        let mut b = rule(Mode::SwingingDoor, 1.0, 0);
        b.metric = "plant.line1.*".into();
        c.set_rules(&[a, b]);
        assert_eq!(c.rule_for("plant.x").unwrap().mode, Mode::Deadband);
        assert_eq!(c.rule_for("plant.line1.temp").unwrap().mode, Mode::SwingingDoor);
        assert!(c.rule_for("other").is_none());
        assert!(c.rule_for("_kairox.annotations").is_none());
        let bad = |m: &str| Rule { metric: m.into(), ..rule(Mode::Deadband, 1.0, 0) }.validate().is_err();
        assert!(bad("") && bad("*") && bad("a*b") && bad("a**") && bad("_kairox.x"));
        assert!(!bad("a.*") && !bad("a"));
        assert!(Rule { deviation: -1.0, ..rule(Mode::Deadband, 1.0, 0) }.validate().is_err());
    }

    #[test]
    fn series_limit_passes_new_series_through() {
        let c = compressor(rule(Mode::Deadband, 10.0, 0));
        c.set_max_series(1);
        let mut b = batch(&[(1, 1.0), (2, 1.0)]);
        c.apply(&mut b, 0);
        assert_eq!(b[0].points.len(), 1);
        let mut other = batch(&[(1, 1.0), (2, 1.0)]);
        other[0].tags.insert("k".into(), "w".into());
        c.apply(&mut other, 0);
        assert_eq!(other[0].points.len(), 2);
        assert_eq!(c.stats().untracked, 2);
    }

    #[test]
    fn idle_series_are_forgotten() {
        let c = compressor(rule(Mode::Deadband, 10.0, 0));
        let mut b = batch(&[(1, 1.0)]);
        c.apply(&mut b, 0);
        assert_eq!(c.stats().series, 1);
        c.flush_due(IDLE_MS, 1000);
        assert_eq!(c.stats().series, 0);
    }

    #[test]
    fn rule_change_stores_held_values() {
        let c = compressor(rule(Mode::SwingingDoor, 1.0, 0));
        let mut b = batch(&[(0, 0.0), (1, 0.0)]);
        c.apply(&mut b, 0);
        let out = c.set_rules(&[]);
        assert_eq!(out.len(), 1);
        assert_eq!(c.stats().series, 0);
        let mut b = batch(&[(2, 0.0), (3, 0.0)]);
        c.apply(&mut b, 0);
        assert_eq!(b[0].points.len(), 2, "no rule: unchanged");
    }
}
