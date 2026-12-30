//! Security, audit and job records in Cassandra, shared by every node.

use crate::{AuditRow, CassandraStore, audit_day};
use async_trait::async_trait;
use kairox_core::Result;
use kairox_storage::records::{AuditEvent, AuditQuery, AuditStore, Outcome, SecretStore};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Security records in `kairos_security.kv`, shared by all nodes.
pub struct CassandraSecrets(pub Arc<CassandraStore>);

#[async_trait]
impl SecretStore for CassandraSecrets {
    async fn list(&self) -> Result<Vec<(String, String)>> {
        self.0.kv_list().await
    }
    async fn get(&self, key: &str) -> Result<Option<String>> {
        self.0.kv_get(key).await
    }
    async fn put(&self, key: &str, value: &str) -> Result<()> {
        self.0.kv_put(key, value).await
    }
    async fn delete(&self, key: &str) -> Result<()> {
        self.0.kv_delete(key).await
    }
}

/// Audit events in `kairos_security.audit_log`, one partition per day.
pub struct CassandraAudit {
    db: Arc<CassandraStore>,
    ttl_secs: i32,
    seq: AtomicU64,
}

impl CassandraAudit {
    /// Events expire after `retention_days` (0: never).
    pub fn new(db: Arc<CassandraStore>, retention_days: u64) -> Self {
        let ttl_secs = retention_days.saturating_mul(86_400).min(i32::MAX as u64) as i32;
        CassandraAudit { db, ttl_secs, seq: AtomicU64::new(0) }
    }
}

/// Days a query may scan, newest first.
const AUDIT_MAX_DAYS: i64 = 800;

#[async_trait]
impl AuditStore for CassandraAudit {
    async fn append(&self, e: &AuditEvent) -> Result<()> {
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        let row = AuditRow {
            time: e.time,
            // An event written twice (pending, then its result) keeps its
            // id, so the result replaces the pending row.
            id: if e.id.is_empty() { format!("{}-{n}", std::process::id()) } else { e.id.clone() },
            actor: e.actor.clone(),
            action: e.action.clone(),
            target: e.target.clone(),
            outcome: e.outcome.as_str().into(),
            detail: e.detail.clone(),
            source: e.source.clone(),
            signature: e.signature.as_ref().and_then(|s| serde_json::to_string(s).ok()).unwrap_or_default(),
        };
        self.db.audit_append(&row, self.ttl_secs).await
    }

    async fn query(&self, q: &AuditQuery) -> Result<Vec<AuditEvent>> {
        let mut out = Vec::new();
        let (first, last) = (audit_day(q.from), audit_day(q.to));
        let mut day = last;
        while day >= first && last - day < AUDIT_MAX_DAYS && out.len() < q.limit {
            for r in self.db.audit_rows(day, q.from, q.to).await? {
                let e = AuditEvent {
                    id: String::new(),
                    time: r.time,
                    actor: r.actor,
                    action: r.action,
                    target: r.target,
                    outcome: Outcome::parse(&r.outcome).unwrap_or(Outcome::Failed),
                    detail: r.detail,
                    source: r.source,
                    signature: (!r.signature.is_empty()).then(|| serde_json::from_str(&r.signature).ok()).flatten(),
                };
                if q.matches(&e) {
                    out.push(e);
                    if out.len() >= q.limit {
                        break;
                    }
                }
            }
            day -= 1;
        }
        Ok(out)
    }
}

/// Job records in `<keyspace>.jobs`.
pub struct CassandraJobs(pub Arc<CassandraStore>);

#[async_trait]
impl SecretStore for CassandraJobs {
    async fn list(&self) -> Result<Vec<(String, String)>> {
        self.0.jobs_list().await
    }
    async fn put(&self, key: &str, value: &str) -> Result<()> {
        self.0.jobs_put(key, value).await
    }
    async fn delete(&self, key: &str) -> Result<()> {
        self.0.jobs_delete(key).await
    }
}
