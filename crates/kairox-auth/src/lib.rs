//! Security and access control (ADR 0006, ADR 0014).
//!
//! Access modes, mandatory admin password (Argon2id), local users and
//! groups, API keys (32 random bytes, stored as SHA-256, optionally limited
//! to metric patterns), per-metric ACL rules, session cookies for the UI,
//! and the audit log. Records live in the Cassandra keyspace
//! `kairos_security` (table `kv`, audit events in `audit_log`) or in files
//! in the data directory, and are cached in memory on every node.

pub mod accounts;
pub mod acl;
pub mod audit;
pub mod cert;
pub mod connreq;
pub mod esign;
pub mod limits;
pub mod lockout;
pub mod security;
pub mod store;

use serde::{Deserialize, Serialize};

pub use accounts::{GroupInfo, ManageError, NewUser, UserUpdate};
pub use acl::{AclRule, KeyRule, MetricPattern, Permission, Subject, TagConditions};
pub use audit::{AuditEvent, AuditQuery, AuditStore, FileAuditStore, MemoryAuditStore, Outcome};
pub use esign::{Signature, SignatureRequest, SignedAction};
pub use limits::{LimitRecord, LimitTarget, LimitValues};
pub use lockout::Lockout;
pub use security::{ApiKey, AuthError, Explanation, Group, Need, Principal, Security, SeriesScope, User};
pub use store::{FileStore, MemorySecretStore, SecretStore};

/// How a node treats unauthenticated requests. The admin pages and APIs
/// always need an administrator, whatever the mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccessMode {
    /// Anyone who can reach the server can read and write every metric
    /// (KairosDB behaviour); ACL rules are kept but not enforced.
    #[default]
    Passwordless,
    /// Open by default; a metric named by any ACL rule is protected and
    /// needs a user or key that the rules (or the key's patterns) allow.
    Mixed,
    /// Every request needs a user or API key; users get only what ACL rules
    /// grant them (deny by default).
    Authenticated,
}
