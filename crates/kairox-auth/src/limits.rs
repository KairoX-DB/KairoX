//! Per-user, per-group and per-API-key limits (ADR 0020).
//!
//! An administrator may cap what one caller asks of a node: queries running
//! at once, points one query reads, how long one query runs, and points
//! written per second. Nothing is limited by default. The records
//! (`limits/<kind>/<name>`) are shared by every node like the other
//! security records; each node enforces them on its own traffic.
//!
//! A user's limit is its own value when set; otherwise the most generous
//! value among its groups that set one (a user may do what any of its
//! groups allows, as with access rules). The built-in `admin` is never
//! limited, so it can always repair a bad setting.

use crate::security::{Principal, Security, now_ms};
use crate::{ManageError, security};
use kairox_core::Error;
use serde::{Deserialize, Serialize};
use std::sync::atomic::Ordering::Relaxed;

pub(crate) const KEY_LIMITS: &str = "limits/";

/// Who a limit set applies to.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum LimitTarget {
    User(String),
    Group(String),
    /// An API key, by id.
    ApiKey(String),
}

impl LimitTarget {
    fn key(&self) -> String {
        match self {
            LimitTarget::User(n) => format!("{KEY_LIMITS}user/{n}"),
            LimitTarget::Group(n) => format!("{KEY_LIMITS}group/{n}"),
            LimitTarget::ApiKey(id) => format!("{KEY_LIMITS}api_key/{id}"),
        }
    }

    /// `user:op`, `group:line1`, `api_key:ab12`.
    pub fn label(&self) -> String {
        match self {
            LimitTarget::User(n) => format!("user:{n}"),
            LimitTarget::Group(n) => format!("group:{n}"),
            LimitTarget::ApiKey(id) => format!("api_key:{id}"),
        }
    }
}

/// Caps on one caller; `None` is unlimited.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitValues {
    /// Queries (query, tags query, delete) running at once on one node.
    #[serde(default)]
    pub max_concurrent_queries: Option<u32>,
    /// Points one query may read.
    #[serde(default)]
    pub max_points_per_query: Option<u64>,
    /// Seconds one query may run.
    #[serde(default)]
    pub max_query_seconds: Option<u32>,
    /// Points written per second on one node (averaged; a batch may borrow
    /// up to one second ahead).
    #[serde(default)]
    pub ingest_points_per_second: Option<u64>,
}

impl LimitValues {
    pub fn is_unlimited(&self) -> bool {
        *self == LimitValues::default()
    }

    /// Fill each unset value from `other`, taking the larger of two set ones.
    fn widen(&mut self, other: &LimitValues) {
        fn w<T: Ord + Copy>(a: &mut Option<T>, b: Option<T>) {
            *a = match (*a, b) {
                (Some(x), Some(y)) => Some(x.max(y)),
                (x, y) => x.or(y),
            };
        }
        w(&mut self.max_concurrent_queries, other.max_concurrent_queries);
        w(&mut self.max_points_per_query, other.max_points_per_query);
        w(&mut self.max_query_seconds, other.max_query_seconds);
        w(&mut self.ingest_points_per_second, other.ingest_points_per_second);
    }

    /// Each value unset here taken from `fallback`.
    fn or(mut self, fallback: &LimitValues) -> LimitValues {
        self.max_concurrent_queries = self.max_concurrent_queries.or(fallback.max_concurrent_queries);
        self.max_points_per_query = self.max_points_per_query.or(fallback.max_points_per_query);
        self.max_query_seconds = self.max_query_seconds.or(fallback.max_query_seconds);
        self.ingest_points_per_second = self.ingest_points_per_second.or(fallback.ingest_points_per_second);
        self
    }

    fn check(&self) -> Result<(), String> {
        let zero = self.max_concurrent_queries == Some(0)
            || self.max_points_per_query == Some(0)
            || self.max_query_seconds == Some(0)
            || self.ingest_points_per_second == Some(0);
        if zero {
            return Err("a limit must be at least 1; leave it empty for no limit".into());
        }
        if self.max_query_seconds.is_some_and(|s| s > 86_400) {
            return Err("the query time limit may be at most 86400 seconds".into());
        }
        Ok(())
    }
}

/// A stored limit set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitRecord {
    pub target: LimitTarget,
    #[serde(flatten)]
    pub limits: LimitValues,
    /// Milliseconds since the epoch.
    pub updated: i64,
}

type R<T> = std::result::Result<T, ManageError>;

impl Security {
    /// Every limit set, ordered by target.
    pub fn list_limits(&self) -> Vec<LimitRecord> {
        self.read().limits.values().cloned().collect()
    }

    /// Set the limits of a user, group or key; all values unset removes the
    /// record.
    pub async fn set_limits(&self, target: LimitTarget, limits: LimitValues) -> R<Option<LimitRecord>> {
        limits.check().map_err(ManageError::Invalid)?;
        {
            let c = self.read();
            let exists = match &target {
                LimitTarget::User(n) => c.users.contains_key(n),
                LimitTarget::Group(n) => c.groups.contains_key(n),
                LimitTarget::ApiKey(id) => c.keys.values().any(|k| &k.id == id),
            };
            if !exists {
                return Err(ManageError::NotFound(format!("no such {}", target.label().replace(':', ": "))));
            }
        }
        if limits.is_unlimited() {
            self.clear_limits(&target).await?;
            return Ok(None);
        }
        let rec = LimitRecord { target: target.clone(), limits, updated: now_ms() };
        let v = serde_json::to_string(&rec).map_err(|e| ManageError::Storage(Error::Storage(e.to_string())))?;
        self.store.put(&target.key(), &v).await?;
        let mut c = self.write();
        c.limits.insert(target, rec.clone());
        self.any_limits.store(true, Relaxed);
        Ok(Some(rec))
    }

    /// Remove the limits of a user, group or key (also when it is deleted).
    pub(crate) async fn clear_limits(&self, target: &LimitTarget) -> R<()> {
        if !self.read().limits.contains_key(target) {
            return Ok(());
        }
        self.store.delete(&target.key()).await?;
        let mut c = self.write();
        c.limits.remove(target);
        self.any_limits.store(!c.limits.is_empty(), Relaxed);
        Ok(())
    }

    /// The limits a caller works under. Cheap when no limit is set at all
    /// (one atomic load), which keeps the ingest path fast by default.
    pub fn limits_of(&self, p: &Principal) -> LimitValues {
        if !self.any_limits.load(Relaxed) {
            return LimitValues::default();
        }
        let c = self.read();
        match p {
            Principal::Admin | Principal::Anonymous => LimitValues::default(),
            Principal::ApiKey { id, .. } => {
                c.limits.get(&LimitTarget::ApiKey(id.clone())).map(|r| r.limits).unwrap_or_default()
            }
            Principal::User { name, .. } => {
                let mut groups = LimitValues::default();
                if let Some(u) = c.users.get(name) {
                    for g in &u.user.groups {
                        if let Some(r) = c.limits.get(&LimitTarget::Group(g.clone())) {
                            groups.widen(&r.limits);
                        }
                    }
                }
                let own = c.limits.get(&LimitTarget::User(name.clone())).map(|r| r.limits).unwrap_or_default();
                own.or(&groups)
            }
        }
    }
}

/// Parse a stored record (used by [`Security::reload`]); `false` when `k`
/// is not a limit record.
pub(crate) fn load(cache: &mut security::Cache, k: &str, v: &str) -> bool {
    if !k.starts_with(KEY_LIMITS) {
        return false;
    }
    match serde_json::from_str::<LimitRecord>(v) {
        Ok(r) => {
            cache.limits.insert(r.target.clone(), r);
        }
        Err(e) => tracing::error!(key = %k, error = %e, "security: bad record"),
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::NewUser;
    use crate::store::MemorySecretStore;
    use crate::{AccessMode, Permission};
    use std::sync::Arc;

    fn lv(q: Option<u32>, rate: Option<u64>) -> LimitValues {
        LimitValues { max_concurrent_queries: q, ingest_points_per_second: rate, ..Default::default() }
    }

    #[tokio::test]
    async fn effective_limits() {
        let s = Security::open(AccessMode::Authenticated, Arc::new(MemorySecretStore::default())).await;
        let op = Principal::User { name: "op".into(), admin: false };
        assert!(s.limits_of(&op).is_unlimited());
        for g in ["a", "b"] {
            s.create_group(g, "").await.unwrap();
        }
        let user = NewUser {
            name: "op".into(),
            password: "a long password".into(),
            admin: false,
            groups: vec!["a".into(), "b".into()],
            full_name: String::new(),
        };
        s.create_user(user).await.unwrap();
        let (key, _) = s.create_key("k", Permission::Write, vec![]).await.unwrap();

        assert!(s.set_limits(LimitTarget::User("nobody".into()), lv(Some(1), None)).await.is_err());
        assert!(s.set_limits(LimitTarget::User("op".into()), lv(Some(0), None)).await.is_err(), "0 is refused");

        s.set_limits(LimitTarget::Group("a".into()), lv(Some(2), Some(100))).await.unwrap();
        s.set_limits(LimitTarget::Group("b".into()), lv(Some(5), None)).await.unwrap();
        // The most generous group value for each limit a group sets.
        assert_eq!(s.limits_of(&op), lv(Some(5), Some(100)));
        // The user's own value wins.
        s.set_limits(LimitTarget::User("op".into()), lv(Some(1), None)).await.unwrap();
        assert_eq!(s.limits_of(&op), lv(Some(1), Some(100)));
        // Keys have their own; the built-in admin is never limited.
        s.set_limits(LimitTarget::ApiKey(key.id.clone()), lv(None, Some(10))).await.unwrap();
        let kp = Principal::ApiKey { id: key.id.clone(), rules: vec![] };
        assert_eq!(s.limits_of(&kp), lv(None, Some(10)));
        assert!(s.limits_of(&Principal::Admin).is_unlimited());

        // Records survive a reload; all-empty removes one.
        s.reload().await.unwrap();
        assert_eq!(s.list_limits().len(), 4);
        assert_eq!(s.limits_of(&op), lv(Some(1), Some(100)));
        assert!(s.set_limits(LimitTarget::User("op".into()), LimitValues::default()).await.unwrap().is_none());
        assert_eq!(s.list_limits().len(), 3);
        // Deleting a group, user or key removes its limits.
        s.delete_group("b").await.unwrap();
        assert_eq!(s.limits_of(&op), lv(Some(2), Some(100)));
        s.revoke_key(&key.id).await.unwrap();
        s.delete_group("a").await.unwrap();
        assert!(s.list_limits().is_empty());
        assert!(s.limits_of(&op).is_unlimited());
    }
}
