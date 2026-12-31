//! Metrics deleted by any server of the cluster.
//!
//! Each server remembers which index entries it has written ([`Caches`]), to
//! write each only once. Deleting a metric removes its entries, and every
//! server has to forget them, or the next points are stored without an index
//! entry and no query finds them.
//!
//! So a delete is recorded in Cassandra, in one row: a version that goes up by
//! one, and the names of the last [`KEEP`] deleted metrics. A write reads the
//! version after its points are stored; if it moved, the server forgets the
//! metrics deleted since and writes their entries again. No message goes from
//! server to server, so none can be missed by one that is down or cut off.

use crate::{CACHE_MAX, CACHE_TTL, CassandraStore, Connected, KIND_METRIC, err, unavailable};
use kairox_core::{Error, Result};
use scylla::client::execution_profile::ExecutionProfileHandle;
use scylla::client::session::Session;
use scylla::statement::SerialConsistency;
use scylla::statement::prepared::PreparedStatement;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) const TABLE: &str = "deleted_metrics";
/// Recorded instead of a name when index tables were emptied (a restore).
pub(crate) const EVERYTHING: &str = "";
/// Names kept in the row. A server that is further behind forgets everything.
const KEEP: usize = 200;
/// Tries to record a delete while other servers record theirs.
const TRIES: u32 = 20;

/// The recorded deletes, as last read.
#[derive(Debug, Default)]
pub(crate) struct Deleted {
    /// Number of deletes ever recorded.
    pub version: i64,
    /// The newest ones, oldest first; the last belongs to `version`.
    names: Vec<String>,
}

impl Deleted {
    /// Names deleted after `version`; `None` if that can be any metric.
    fn since(&self, version: i64) -> Option<&[String]> {
        let missed = usize::try_from(self.version - version).ok()?;
        let names = &self.names[self.names.len().checked_sub(missed)?..];
        (!names.iter().any(|n| n == EVERYTHING)).then_some(names)
    }

    /// Whether one of `metrics` may have been deleted after `version`.
    pub fn any_since<'a>(&self, version: i64, mut metrics: impl Iterator<Item = &'a str>) -> bool {
        if self.version == version {
            return false;
        }
        let Some(names) = self.since(version) else { return true };
        let names: HashSet<&str> = names.iter().map(String::as_str).collect();
        metrics.any(|m| names.contains(m))
    }
}

/// Index entries this server has written and need not write again.
#[derive(Default)]
pub(crate) struct Caches {
    since: Option<Instant>,
    /// Series id to [`name_hash`] of its metric.
    pub series: HashMap<i64, u64>,
    pub rows: HashSet<(i64, i64)>,
    pub strings: HashSet<(&'static str, String)>,
    /// The deletes these entries take into account.
    pub deleted: Arc<Deleted>,
    /// Goes up with every [`Caches::reset`].
    pub resets: u64,
}

pub(crate) fn name_hash(metric: &str) -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    metric.hash(&mut h);
    h.finish()
}

impl Caches {
    pub fn maybe_reset(&mut self) {
        let size = self.series.len() + self.rows.len() + self.strings.len();
        if self.since.is_none_or(|t| t.elapsed() > CACHE_TTL) || size > CACHE_MAX {
            self.reset();
        }
    }

    /// Forget every entry.
    pub fn reset(&mut self) {
        *self = Caches {
            since: Some(Instant::now()),
            deleted: self.deleted.clone(),
            resets: self.resets + 1,
            ..Default::default()
        };
    }

    /// Take newly read deletes into account.
    fn apply(&mut self, deleted: Arc<Deleted>) {
        match deleted.since(self.deleted.version) {
            None => self.reset(),
            Some(names) => {
                let gone: HashSet<u64> = names.iter().map(|n| name_hash(n)).collect();
                let mut ids = HashSet::new();
                if !gone.is_empty() {
                    self.series.retain(|id, metric| !gone.contains(metric) || !ids.insert(*id));
                }
                if !ids.is_empty() {
                    self.rows.retain(|(id, _)| !ids.contains(id));
                }
                for n in names {
                    self.strings.remove(&(KIND_METRIC, n.clone()));
                }
            }
        }
        self.deleted = deleted;
    }
}

pub(crate) struct DeletedStmts {
    version: PreparedStatement,
    all: PreparedStatement,
    first: PreparedStatement,
    next: PreparedStatement,
}

pub(crate) fn table(ks: &str) -> String {
    format!("CREATE TABLE IF NOT EXISTS {ks}.{TABLE} (id int PRIMARY KEY, version bigint, names frozen<list<text>>)")
}

/// `None` if the table is missing: KairoX works without it, as before.
pub(crate) async fn prepare(session: &Session, ks: &str, write: &ExecutionProfileHandle) -> Option<DeletedStmts> {
    let prep = |q: String| async move {
        let mut p = session.prepare(q).await?;
        p.set_execution_profile_handle(Some(write.clone()));
        p.set_serial_consistency(Some(SerialConsistency::Serial));
        Ok::<_, scylla::errors::PrepareError>(p)
    };
    let t = format!("{ks}.{TABLE}");
    let all = async {
        Ok::<_, scylla::errors::PrepareError>(DeletedStmts {
            version: prep(format!("SELECT version FROM {t} WHERE id = 0")).await?,
            all: prep(format!("SELECT version, names FROM {t} WHERE id = 0")).await?,
            first: prep(format!("INSERT INTO {t} (id, version, names) VALUES (0, ?, ?) IF NOT EXISTS")).await?,
            next: prep(format!("UPDATE {t} SET version = ?, names = ? WHERE id = 0 IF version = ?")).await?,
        })
    };
    all.await
        .inspect_err(|e| {
            tracing::warn!(
                "table {t}: {e}. A metric deleted on one server and written again through another can stay \
                 invisible for up to 5 minutes; create the table (or set create_schema = true) and restart"
            )
        })
        .ok()
}

impl CassandraStore {
    /// Bring this server up to date with the recorded deletes.
    pub(crate) async fn sync_deleted(&self, c: &Connected) -> Result<Arc<Deleted>> {
        let known = self.caches().deleted.clone();
        let Some(st) = &c.deleted else { return Ok(known) };
        let r = c.session.execute_unpaged(&st.version, ()).await.map_err(unavailable)?;
        let r = r.into_rows_result().map_err(err)?;
        let version = r.maybe_first_row::<(i64,)>().map_err(err)?.map_or(0, |(v,)| v);
        if version == known.version {
            return Ok(known);
        }
        let now = Arc::new(read(c, st).await?);
        self.caches().apply(now.clone());
        Ok(now)
    }

    /// Record that `metric` was deleted, for every server, this one included.
    pub(crate) async fn record_deleted(&self, c: &Connected, metric: &str) -> Result<()> {
        let Some(st) = &c.deleted else {
            self.reset_caches();
            return Ok(());
        };
        let _one = self.recording.lock().await;
        let mut last = None;
        for n in 0..TRIES {
            if n > 0 {
                // Another server was faster, or Cassandra did not answer.
                let spread = name_hash(&format!("{metric}{:?}", Instant::now())) % 50;
                tokio::time::sleep(Duration::from_millis(u64::from(n) * 5 + spread)).await;
            }
            match self.try_record(c, st, metric).await {
                Ok(true) => {
                    self.sync_deleted(c).await?;
                    return Ok(());
                }
                Ok(false) => {}
                Err(e) if n >= 2 => return Err(e),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| Error::Unavailable("other servers are deleting metrics too; try again".into())))
    }

    /// One compare-and-set (Paxos, so the versions have one order everywhere).
    async fn try_record(&self, c: &Connected, st: &DeletedStmts, metric: &str) -> Result<bool> {
        let Deleted { version, mut names } = read(c, st).await?;
        names.push(metric.to_string());
        names.drain(..names.len().saturating_sub(KEEP));
        let r = if version == 0 {
            c.session.execute_unpaged(&st.first, (1i64, names)).await
        } else {
            c.session.execute_unpaged(&st.next, (version + 1, names, version)).await
        };
        crate::applied(r.map_err(unavailable)?)
    }
}

async fn read(c: &Connected, st: &DeletedStmts) -> Result<Deleted> {
    let r = c.session.execute_unpaged(&st.all, ()).await.map_err(unavailable)?.into_rows_result().map_err(err)?;
    let row = r.maybe_first_row::<(i64, Vec<String>)>().map_err(err)?;
    Ok(row.map(|(version, names)| Deleted { version, names }).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deleted(version: i64, names: &[&str]) -> Deleted {
        Deleted { version, names: names.iter().map(|n| n.to_string()).collect() }
    }

    #[test]
    fn which_metrics_were_deleted_since() {
        let d = deleted(5, &["a", "b", "c"]);
        let any = |v, m: &str| d.any_since(v, [m].into_iter());
        assert!(!any(5, "c"));
        assert!(any(4, "c") && !any(4, "b"));
        assert!(any(2, "a") && !any(2, "x"));
        assert!(any(1, "x"), "too far behind to tell");
        assert!(any(6, "x"), "the row was lost and started over");
        assert!(deleted(2, &["a", EVERYTHING]).any_since(1, ["x"].into_iter()));
    }

    #[test]
    fn a_delete_forgets_only_its_metric() {
        let mut c = Caches::default();
        c.series.extend([(1, name_hash("a")), (2, name_hash("b"))]);
        c.rows.extend([(1, 0), (1, 9), (2, 0)]);
        c.strings.extend([(KIND_METRIC, "a".to_string()), (KIND_METRIC, "b".to_string())]);
        c.apply(Arc::new(deleted(1, &["a"])));
        assert_eq!(c.series.keys().collect::<Vec<_>>(), [&2]);
        assert_eq!(c.rows, HashSet::from([(2, 0)]));
        assert_eq!(c.strings, HashSet::from([(KIND_METRIC, "b".to_string())]));
        c.apply(Arc::new(deleted(2, &["a", EVERYTHING])));
        assert!(c.series.is_empty() && c.rows.is_empty() && c.strings.is_empty());
        assert_eq!((c.deleted.version, c.resets), (2, 1));
    }
}
