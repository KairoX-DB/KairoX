//! Type locks (`/api/v1/type-locks`): metrics that accept values of one data
//! type only ([`kairox_storage::type_locks`]).
//!
//! | Endpoint                               | Notes                                          |
//! |----------------------------------------|------------------------------------------------|
//! | `GET    /api/v1/type-locks`            | every lock, by metric                          |
//! | `POST   /api/v1/type-locks`            | lock a metric that holds no data yet (admin)   |
//! | `DELETE /api/v1/type-locks/{metric}`   | remove a lock (admin); stored data stays       |
//!
//! A lock takes effect in this order: store it, have every live server
//! confirm it, then look whether the metric holds data after all. A write
//! that was accepted before the last server confirmed is therefore seen.

use crate::{AccessExt, Api, Ctx, auth, errors, parse_json, storage_error};
use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use kairox_core::{DataType, WriteBatch};
use kairox_storage::TagFilter;
use kairox_storage::type_locks::{Refused, TypeLocks};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

/// How often each server reads the locks again, should it have missed a change.
const RELOAD_EVERY: Duration = Duration::from_secs(30);
/// The command that tells another server ([`kairox_cluster::Cluster::command`]).
pub(crate) const COMMAND: &str = "type-lock";
/// How long a value accepted just before the lock may take to show up.
const SETTLE: Duration = Duration::from_secs(3);

/// A metric's lock: only values of `type` are accepted.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Lock {
    metric: String,
    #[serde(rename = "type", default = "number")]
    data_type: DataType,
}

fn number() -> DataType {
    DataType::Number
}

/// Stands for the type in a change sent to another server: the lock is gone.
const UNLOCKED: &str = "none";

fn check_name(metric: &str) -> Result<(), String> {
    if metric.trim().is_empty() || metric.len() > kairox_ingest::MAX_NAME_BYTES {
        return Err(format!("metric must be a name of 1 to {} bytes", kairox_ingest::MAX_NAME_BYTES));
    }
    kairox_query::corrections::check_name(metric)
}

impl Api {
    pub fn type_locks(&self) -> &Arc<TypeLocks> {
        &self.type_locks
    }

    /// Parse a write or correction request with its metrics' locks in mind,
    /// and take out the values they refuse.
    pub(crate) async fn parse_points(
        &self,
        body: &serde_json::Value,
    ) -> Result<(Vec<WriteBatch>, Refused), Vec<String>> {
        let l = &self.type_locks;
        l.learn(kairox_ingest::json::names(body)).await;
        let mut batches = kairox_ingest::json::parse_with(body, &|m| l.of(m))?;
        let refused = l.sift(&mut batches);
        Ok((batches, refused))
    }

    /// Put a change in force here and on every live server. Whether any of
    /// them has written the metric before.
    async fn spread_lock(&self, metric: &str, data_type: Option<DataType>) -> Result<bool, String> {
        let mut used = self.type_locks.apply(metric, data_type);
        let Some(c) = self.cluster() else { return Ok(used) };
        let text = format!("{} {metric}", data_type.map_or(UNLOCKED, |t| t.as_str()));
        let others: Vec<String> = c.members().into_iter().filter(|m| m.alive && m.id != c.id()).map(|m| m.id).collect();
        let answers = others.iter().map(|id| c.command(id, COMMAND, &text));
        let mut failed = Vec::new();
        for (id, a) in others.iter().zip(futures::future::join_all(answers).await) {
            match a {
                Ok(m) => used |= m == USED,
                Err(e) => failed.push(format!("{id}: {e}")),
            }
        }
        if failed.is_empty() { Ok(used) } else { Err(failed.join("; ")) }
    }

    async fn holds_data(&self, metric: &str) -> kairox_core::Result<bool> {
        Ok(!self.store.series(metric, &TagFilter::all(), i64::MIN, i64::MAX).await?.is_empty())
    }

    /// Take a lock away, everywhere. A server that misses it reads the locks
    /// again within [`RELOAD_EVERY`].
    pub(crate) async fn remove_lock(&self, metric: &str) -> kairox_core::Result<()> {
        self.type_locks.delete_lock(metric).await?;
        if let Err(e) = self.spread_lock(metric, None).await {
            tracing::warn!(metric, "type lock removed; not every server confirmed: {e}");
        }
        Ok(())
    }

    /// Lock `metric`, or say why not.
    async fn lock_type(&self, metric: &str, t: DataType) -> Result<(), Response> {
        let conflict = |m: String| errors(StatusCode::CONFLICT, vec![m]);
        let has_data = || {
            conflict(format!(
                "metric '{metric}' already holds data; only a metric without data can be locked to a type"
            ))
        };
        match self.type_locks.stored_for(metric).await.map_err(storage_error)?.first() {
            Some(old) if *old == t => return Ok(()),
            Some(old) => return Err(conflict(format!("metric '{metric}' is locked to {old}; remove that lock first"))),
            None => {}
        }
        if self.holds_data(metric).await.map_err(storage_error)? {
            return Err(has_data());
        }
        self.type_locks.store_lock(metric, t).await.map_err(storage_error)?;
        let undo = async |r: Response| {
            if let Err(e) = self.remove_lock(metric).await {
                tracing::warn!(metric, "taking back a type lock: {e}");
            }
            r
        };
        // Someone may have locked it to another type at the same moment.
        match self.type_locks.stored_for(metric).await {
            Ok(l) if l.len() > 1 => {
                let r = conflict(format!("metric '{metric}' was locked by someone else at the same time; try again"));
                return Err(undo(r).await);
            }
            Ok(_) => {}
            Err(e) => return Err(undo(storage_error(e)).await),
        }
        let used = match self.spread_lock(metric, Some(t)).await {
            Ok(used) => used,
            Err(e) => {
                let r = errors(
                    StatusCode::SERVICE_UNAVAILABLE,
                    vec![format!("not every server confirmed the lock, so it was not set ({e})")],
                );
                return Err(undo(r).await);
            }
        };
        // Written before: the last of it may still be on its way to storage.
        let until = tokio::time::Instant::now() + if used { SETTLE } else { Duration::ZERO };
        loop {
            match self.holds_data(metric).await {
                Ok(true) => return Err(undo(has_data()).await),
                Ok(false) if tokio::time::Instant::now() >= until => return Ok(()),
                Ok(false) => tokio::time::sleep(Duration::from_millis(200)).await,
                Err(e) => return Err(undo(storage_error(e)).await),
            }
        }
    }
}

const USED: &str = "used";

/// A change sent by another server: the type, a space and the metric.
pub(crate) fn command(api: &Api, text: &str) -> Result<String, String> {
    let (name, metric) = text.split_once(' ').ok_or("a type lock needs a type and a metric")?;
    check_name(metric)?;
    let data_type = DataType::ALL.into_iter().find(|t| t.as_str() == name);
    if data_type.is_none() && name != UNLOCKED {
        return Err(format!("unknown data type '{name}'"));
    }
    Ok(if api.type_locks.apply(metric, data_type) { USED.into() } else { String::new() })
}

/// What a sender reads about refused values, when `saved` others were stored.
pub(crate) fn refusal(r: Refused, saved: usize) -> Vec<String> {
    let mut e = r.errors;
    if r.points > e.len() {
        e.push(format!("{} more values were refused", r.points - e.len()));
    }
    if saved > 0 {
        e.push(format!("the other {saved} values of this request were saved"));
    }
    e
}

/// Read the locks, and again every [`RELOAD_EVERY`].
pub fn spawn(api: Ctx) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(RELOAD_EVERY);
        loop {
            tick.tick().await;
            if let Err(e) = api.type_locks.reload().await {
                tracing::warn!(error = %e, "reading type locks failed; the known ones stay in force");
            }
        }
    });
}

pub async fn list(State(api): State<Ctx>, access: AccessExt) -> Response {
    if let Err(e) = api.type_locks.reload().await {
        return storage_error(e);
    }
    let mut locks = api.type_locks.list();
    if let Some(a) = &access {
        locks.retain(|m, _| a.sees(vec![m.clone()]));
    }
    let locks: Vec<Lock> = locks.into_iter().map(|(metric, data_type)| Lock { metric, data_type }).collect();
    Json(json!({ "locks": locks })).into_response()
}

pub async fn put(State(api): State<Ctx>, body: Bytes) -> Response {
    let lock: Lock = match parse_json(&body).and_then(|b| {
        serde_json::from_value(b).map_err(|e| errors(StatusCode::BAD_REQUEST, vec![format!("invalid type lock: {e}")]))
    }) {
        Ok(l) => l,
        Err(r) => return r,
    };
    if let Err(e) = check_name(&lock.metric) {
        return errors(StatusCode::BAD_REQUEST, vec![e]);
    }
    if let Err(r) = api.lock_type(&lock.metric, lock.data_type).await {
        return r;
    }
    let target = lock.metric.clone();
    auth::noted((StatusCode::OK, Json(lock)).into_response(), Some(target), "")
}

pub async fn remove(State(api): State<Ctx>, Path(metric): Path<String>) -> Response {
    match api.type_locks.stored_for(&metric).await {
        Ok(l) if l.is_empty() => {
            return errors(StatusCode::NOT_FOUND, vec![format!("metric '{metric}' has no type lock")]);
        }
        Ok(_) => {}
        Err(e) => return storage_error(e),
    }
    if let Err(e) = api.remove_lock(&metric).await {
        return storage_error(e);
    }
    auth::noted(StatusCode::NO_CONTENT.into_response(), Some(metric), "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairox_storage::memory::MemoryStore;

    #[test]
    fn changes_from_another_server() {
        let api = Api::new(Arc::new(MemoryStore::new()), crate::Limits::default());
        command(&api, "bool door open").unwrap();
        assert_eq!(api.type_locks.of("door open"), Some(DataType::Bool), "a name may hold spaces");
        for bad in ["", "bool", "bool ", "text door", "none _kairox.corrections"] {
            assert!(command(&api, bad).is_err(), "{bad:?}");
        }
        command(&api, "none door open").unwrap();
        assert_eq!(api.type_locks.of("door open"), None);
    }
}
