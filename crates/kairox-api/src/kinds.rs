//! Tells a sender that a value is of another kind than its series.
//!
//! Nothing is refused: the storage notes the kinds of each series and the
//! query sets the others aside. This only remembers what this node has seen,
//! and asks the storage when a value is not a number (which is rare).

use kairox_core::{WriteBatch, kinds};
use kairox_storage::Storage;
use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MAX_SERIES: usize = 1_000_000;
const ASK_AGAIN: Duration = Duration::from_secs(10);
const MAX_WARNINGS: usize = 20;

#[derive(Default)]
pub struct Seen {
    hasher: RandomState,
    /// Kinds per series, and when the storage was last asked.
    series: Mutex<HashMap<u64, (u8, Option<Instant>)>>,
}

impl Seen {
    pub fn forget(&self) {
        self.series.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// Note the kinds in `batches`; what the sender should know.
    pub async fn note(&self, store: &(dyn Storage + '_), batches: &[WriteBatch]) -> Vec<String> {
        let mut odd = Vec::new();
        {
            let mut seen = self.series.lock().unwrap_or_else(|e| e.into_inner());
            if seen.len() > MAX_SERIES {
                seen.clear();
            }
            for b in batches {
                let new = b.points.iter().fold(0, |k, p| k | p.value.kind());
                let key = self.hasher.hash_one((&b.name, &b.tags));
                let e = seen.entry(key).or_default();
                let before = e.0;
                e.0 |= new;
                if e.0 != kinds::NUMBER {
                    let ask = e.1.is_none_or(|t| t.elapsed() > ASK_AGAIN);
                    odd.push((b, key, before, new, ask));
                }
            }
        }
        let mut out = Vec::new();
        for (b, key, mut before, new, ask) in odd {
            if ask && let Ok(k) = store.series_kinds(&b.name, &b.tags).await {
                before |= k;
                let mut seen = self.series.lock().unwrap_or_else(|e| e.into_inner());
                let e = seen.entry(key).or_default();
                e.0 |= k;
                e.1 = Some(Instant::now());
            }
            let (was, is) = (kinds::main(before), kinds::main(before | new));
            if out.len() >= MAX_WARNINGS {
                break;
            }
            let n = b.points.iter().filter(|p| p.value.kind() != is).count();
            if n > 0 {
                out.push(format!(
                    "{}: {n} values are not of kind {} like the series; they are saved but set aside from its results",
                    b.name,
                    kinds::name(is)
                ));
            }
            if was != 0 && was != is {
                out.push(format!(
                    "{}: held only {} so far and is a {} series from now on; the earlier values are kept but set aside",
                    b.name,
                    kinds::name(was),
                    kinds::name(is)
                ));
            }
        }
        out
    }
}
