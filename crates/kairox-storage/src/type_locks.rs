//! Type locks: metrics that accept values of one data type only.
//!
//! A lock is stored in the metadata store (service [`SERVICE`], the type as
//! service key, the metric as key). Only a metric without data can be locked,
//! so a server asks the store about each metric once, before its first write
//! to it. Changes reach the other servers at once (the API tells them) and,
//! should one miss it, with the next [`TypeLocks::reload`].
//!
//! While the storage is away, the locks known so far stay in force; a copy on
//! disk ([`TypeLocks::keep_copy`]) carries them over a restart. Values of a
//! metric nobody has asked about yet are then accepted: losing them would be
//! worse.

use crate::Storage;
use kairox_core::{DataType, Result, Value, WriteBatch};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

pub const SERVICE: &str = "_type_locks";
/// Longest wait for the store before a write goes on without an answer.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);
/// After a failed lookup, the store is left alone for this long.
const LOOKUP_PAUSE: Duration = Duration::from_secs(5);
/// More unknown metrics than this in one request: read all locks instead.
const ONE_BY_ONE: usize = 4;
/// Names remembered as not locked; above it they are looked up again.
const MAX_FREE: usize = 2_000_000;
/// Refused values listed one by one in an answer.
const MAX_LISTED: usize = 20;

#[derive(Default)]
struct State {
    locks: HashMap<String, DataType>,
    /// Metrics the store has no lock for.
    free: HashSet<String>,
    /// Changes made by [`TypeLocks::apply`]: a listing that was read across
    /// one is out of date.
    changes: u64,
}

pub struct TypeLocks {
    store: Arc<dyn Storage>,
    state: RwLock<State>,
    pause: Mutex<Option<Instant>>,
    copy: Mutex<Option<PathBuf>>,
}

/// What [`TypeLocks::sift`] took out.
#[derive(Debug, Default, PartialEq)]
pub struct Refused {
    pub points: usize,
    /// One line per value, the first [`MAX_LISTED`] of them.
    pub errors: Vec<String>,
}

impl TypeLocks {
    pub fn new(store: Arc<dyn Storage>) -> TypeLocks {
        TypeLocks { store, state: Default::default(), pause: Default::default(), copy: Default::default() }
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, State> {
        self.state.read().unwrap_or_else(|e| e.into_inner())
    }

    fn state(&self) -> std::sync::RwLockWriteGuard<'_, State> {
        self.state.write().unwrap_or_else(|e| e.into_inner())
    }

    /// Start from the copy in `file`, and keep it current.
    pub fn keep_copy(&self, file: PathBuf) {
        match std::fs::read(&file) {
            Ok(b) => match serde_json::from_slice::<HashMap<String, DataType>>(&b) {
                Ok(locks) => self.state().locks = locks,
                Err(e) => tracing::warn!(file = %file.display(), "type locks: unreadable copy: {e}"),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!(file = %file.display(), "type locks: {e}"),
        }
        *self.copy.lock().unwrap_or_else(|e| e.into_inner()) = Some(file);
    }

    fn save_copy(&self) {
        let copy = self.copy.lock().unwrap_or_else(|e| e.into_inner());
        let Some(file) = &*copy else { return };
        let text = serde_json::to_vec(&self.list()).unwrap_or_default();
        let tmp = file.with_extension("tmp");
        if let Err(e) = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, file)) {
            tracing::warn!(file = %file.display(), "type locks: keeping a copy: {e}");
        }
    }

    /// Every lock in the store.
    async fn stored(&self) -> Result<HashMap<String, DataType>> {
        let mut out = HashMap::new();
        for t in DataType::ALL {
            out.extend(self.store.meta_keys(SERVICE, t.as_str()).await?.into_iter().map(|m| (m, t)));
        }
        Ok(out)
    }

    /// The lock of one metric in the store.
    pub async fn stored_for(&self, metric: &str) -> Result<Vec<DataType>> {
        let found = futures::future::try_join_all(
            DataType::ALL
                .map(|t| async move { self.store.meta_get(SERVICE, t.as_str(), metric).await.map(|v| (t, v)) }),
        );
        Ok(found.await?.into_iter().filter_map(|(t, v)| v.map(|_| t)).collect())
    }

    /// Read every lock again.
    pub async fn reload(&self) -> Result<()> {
        let before = self.read().changes;
        let locks = self.stored().await?;
        let mut s = self.state();
        if s.changes != before || s.locks == locks {
            return Ok(());
        }
        s.free.retain(|m| !locks.contains_key(m));
        // Metrics whose lock is gone are looked up again when needed.
        s.locks = locks;
        drop(s);
        self.save_copy();
        Ok(())
    }

    /// Find out about the metrics of a request that are not known yet. Call
    /// before [`TypeLocks::of`] and [`TypeLocks::sift`].
    pub async fn learn<'a>(&self, metrics: impl Iterator<Item = &'a str>) {
        let (unknown, before) = {
            let s = self.read();
            let unknown: HashSet<&str> =
                metrics.filter(|m| !s.free.contains(*m) && !s.locks.contains_key(*m)).collect();
            (unknown, s.changes)
        };
        if unknown.is_empty() || self.paused() {
            return;
        }
        let find = async {
            if unknown.len() > ONE_BY_ONE {
                return self.stored().await;
            }
            let mut found = HashMap::new();
            for m in &unknown {
                found.extend(self.stored_for(m).await?.first().map(|t| (m.to_string(), *t)));
            }
            Ok(found)
        };
        let found = match tokio::time::timeout(LOOKUP_TIMEOUT, find).await {
            Ok(Ok(f)) => f,
            r => {
                let why = r.map_or_else(
                    |_| "no answer in time".to_string(),
                    |r| r.err().map_or_else(String::new, |e| e.to_string()),
                );
                tracing::warn!("type locks: cannot look up new metrics, accepting their values: {why}");
                *self.pause.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now() + LOOKUP_PAUSE);
                return;
            }
        };
        let mut s = self.state();
        if s.free.len() + unknown.len() > MAX_FREE {
            s.free.clear();
        }
        let mut new = false;
        for m in unknown {
            if s.locks.contains_key(m) {
                continue;
            }
            match found.get(m) {
                // A lock removed meanwhile must not come back.
                Some(t) if s.changes == before => {
                    s.locks.insert(m.to_string(), *t);
                    new = true;
                }
                Some(_) => {}
                None => {
                    s.free.insert(m.to_string());
                }
            }
        }
        drop(s);
        if new {
            self.save_copy();
        }
    }

    fn paused(&self) -> bool {
        self.pause.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|t| t > Instant::now())
    }

    /// The type `metric` is locked to.
    pub fn of(&self, metric: &str) -> Option<DataType> {
        self.read().locks.get(metric).copied()
    }

    /// Every lock known here, by metric.
    pub fn list(&self) -> BTreeMap<String, DataType> {
        self.read().locks.iter().map(|(m, t)| (m.clone(), *t)).collect()
    }

    /// Put a lock in force on this server, or take it away. Whether this
    /// server has seen writes to the metric before.
    pub fn apply(&self, metric: &str, lock: Option<DataType>) -> bool {
        let mut s = self.state();
        s.changes += 1;
        let used = s.free.contains(metric);
        match lock {
            Some(t) => {
                s.free.remove(metric);
                s.locks.insert(metric.to_string(), t);
            }
            None => {
                s.locks.remove(metric);
            }
        }
        drop(s);
        self.save_copy();
        used
    }

    pub async fn store_lock(&self, metric: &str, t: DataType) -> Result<()> {
        self.store.meta_put(SERVICE, t.as_str(), metric, "locked").await
    }

    pub async fn delete_lock(&self, metric: &str) -> Result<()> {
        for t in self.stored_for(metric).await? {
            self.store.meta_delete(SERVICE, t.as_str(), metric).await?;
        }
        Ok(())
    }

    /// Take the values out of `batches` that their metric's lock refuses.
    pub fn sift(&self, batches: &mut Vec<WriteBatch>) -> Refused {
        let mut out = Refused::default();
        let s = self.read();
        if s.locks.is_empty() {
            return out;
        }
        for b in batches.iter_mut() {
            let Some(&lock) = s.locks.get(&b.name) else { continue };
            b.points.retain(|p| {
                let t = p.value.data_type();
                if t == lock {
                    return true;
                }
                out.points += 1;
                if out.errors.len() < MAX_LISTED {
                    out.errors.push(format!(
                        "metric '{}' is locked to {lock}: the {t} {} at {} was refused",
                        b.name,
                        shown(&p.value),
                        p.ts
                    ));
                }
                false
            });
        }
        drop(s);
        if out.points > 0 {
            batches.retain(|b| !b.points.is_empty());
        }
        out
    }
}

/// A value as JSON, cut to a readable length.
fn shown(v: &Value) -> String {
    const MAX: usize = 60;
    let text = serde_json::to_string(v).unwrap_or_default();
    if text.chars().count() <= MAX { text } else { text.chars().take(MAX).chain("...".chars()).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryStore;
    use kairox_core::Point;

    fn batch(name: &str, values: Vec<Value>) -> WriteBatch {
        let points = values.into_iter().enumerate().map(|(i, v)| Point::new(i as i64, v)).collect();
        WriteBatch { name: name.into(), tags: [("h".to_string(), "a".to_string())].into(), points }
    }

    #[tokio::test]
    async fn refuses_other_types_and_keeps_the_rest() {
        let l = TypeLocks::new(Arc::new(MemoryStore::default()));
        l.apply("temp", Some(DataType::Number));
        let mut b = vec![
            batch("temp", vec![Value::Long(1), Value::text("ERROR"), Value::Double(2.5), Value::Bool(true)]),
            batch("temp", vec![Value::text(&"x".repeat(500))]),
            batch("free", vec![Value::text("ERROR")]),
        ];
        let r = l.sift(&mut b);
        assert_eq!(r.points, 3);
        assert_eq!(r.errors[0], r#"metric 'temp' is locked to number: the string "ERROR" at 1 was refused"#);
        assert!(r.errors[2].len() < 150);
        assert_eq!(b.len(), 2, "a batch without points is gone");
        assert_eq!(b[0].points.len(), 2);
    }

    #[tokio::test]
    async fn finds_locks_made_elsewhere() {
        let store: Arc<dyn Storage> = Arc::new(MemoryStore::default());
        let (a, b) = (TypeLocks::new(store.clone()), TypeLocks::new(store));
        a.store_lock("m", DataType::String).await.unwrap();
        b.learn(["m", "other"].into_iter()).await;
        assert_eq!((b.of("m"), b.of("other")), (Some(DataType::String), None));
        // Known as free: only told or by a reload.
        a.store_lock("other", DataType::Bool).await.unwrap();
        b.learn(["other"].into_iter()).await;
        assert_eq!(b.of("other"), None);
        b.reload().await.unwrap();
        assert_eq!(b.of("other"), Some(DataType::Bool));
        a.delete_lock("m").await.unwrap();
        b.reload().await.unwrap();
        assert_eq!(b.of("m"), None);
        // Many new metrics at once.
        let names: Vec<String> = (0..50).map(|i| format!("m{i}")).collect();
        a.store_lock("m7", DataType::Array).await.unwrap();
        b.learn(names.iter().map(String::as_str)).await;
        assert_eq!(
            b.list().into_iter().collect::<Vec<_>>(),
            vec![("m7".to_string(), DataType::Array), ("other".to_string(), DataType::Bool)]
        );
    }

    #[test]
    fn a_copy_survives_a_restart() {
        let dir = std::env::temp_dir().join(format!("kairox-type-locks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("type-locks.json");
        let a = TypeLocks::new(Arc::new(MemoryStore::default()));
        a.keep_copy(file.clone());
        a.apply("m", Some(DataType::Number));
        let b = TypeLocks::new(Arc::new(MemoryStore::default()));
        b.keep_copy(file);
        assert_eq!(b.of("m"), Some(DataType::Number));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
