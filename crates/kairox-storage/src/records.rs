//! Security, audit and job records: what every node of a cluster must see
//! the same. A backend that several nodes share stores them itself; other
//! backends leave them in files in the node's data directory
//! (`kairox-auth`).

use async_trait::async_trait;
use kairox_core::Result;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Small JSON strings under keys like `admin` or `job/<id>`. Security and
/// job records are two separate stores.
#[async_trait]
pub trait SecretStore: Send + Sync {
    /// Every record as `(key, value)`.
    async fn list(&self) -> Result<Vec<(String, String)>>;
    /// One record, read from the store now (not a cache). The default
    /// scans [`SecretStore::list`].
    async fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.list().await?.into_iter().find(|(k, _)| k == key).map(|(_, v)| v))
    }
    async fn put(&self, key: &str, value: &str) -> Result<()>;
    async fn delete(&self, key: &str) -> Result<()>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    /// Refused: bad credentials or not allowed.
    Denied,
    /// Allowed, but failed (bad input, storage error).
    Failed,
    /// Recorded before a change ran (`security.audit_required`); replaced
    /// by the result once it is known. An event still `pending` means the
    /// change was let through but its result could not be recorded.
    Pending,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Denied => "denied",
            Outcome::Failed => "failed",
            Outcome::Pending => "pending",
        }
    }

    pub fn parse(s: &str) -> Option<Outcome> {
        match s {
            "ok" => Some(Outcome::Ok),
            "denied" => Some(Outcome::Denied),
            "failed" => Some(Outcome::Failed),
            "pending" => Some(Outcome::Pending),
            _ => None,
        }
    }

    /// From an HTTP status code.
    pub fn from_status(code: u16) -> Outcome {
        match code {
            200..=399 => Outcome::Ok,
            401 | 403 => Outcome::Denied,
            _ => Outcome::Failed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEvent {
    /// Identifies the event when it is written twice: first as
    /// [`Outcome::Pending`] before a change, then with its result, which
    /// replaces the first (`security.audit_required`). Usually empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// Milliseconds since the epoch.
    pub time: i64,
    /// `admin`, `user:<name>`, `api_key:<id>` or `anonymous`.
    pub actor: String,
    /// Dotted name such as `user.create` or `auth.login`.
    pub action: String,
    /// What it acted on (a user name, key id, metric, path), may be empty.
    #[serde(default)]
    pub target: String,
    pub outcome: Outcome,
    /// Extra facts or the error, may be empty.
    #[serde(default)]
    pub detail: String,
    /// Client IP address, may be empty.
    #[serde(default)]
    pub source: String,
    /// The electronic signature the action was signed with, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<Signature>,
}

impl AuditEvent {
    /// The event with a signature attached.
    pub fn signed(mut self, s: Option<Signature>) -> Self {
        self.signature = s;
        self
    }
}

/// Which events to list, newest first.
#[derive(Debug, Clone)]
pub struct AuditQuery {
    /// Milliseconds since the epoch, inclusive.
    pub from: i64,
    pub to: i64,
    pub limit: usize,
    /// Exact actor.
    pub actor: Option<String>,
    /// Action prefix (`user.` or `user.create`).
    pub action: Option<String>,
    pub outcome: Option<Outcome>,
}

impl AuditQuery {
    pub fn matches(&self, e: &AuditEvent) -> bool {
        e.time >= self.from
            && e.time <= self.to
            && self.actor.as_deref().is_none_or(|a| e.actor == a)
            && self.action.as_deref().is_none_or(|a| e.action.starts_with(a))
            && self.outcome.is_none_or(|o| e.outcome == o)
    }
}

#[async_trait]
pub trait AuditStore: Send + Sync {
    /// Store an event. An event whose `id` (with its `time`) was stored
    /// before replaces that one.
    async fn append(&self, e: &AuditEvent) -> Result<()>;
    /// Matching events, newest first, at most `q.limit`.
    async fn query(&self, q: &AuditQuery) -> Result<Vec<AuditEvent>>;
}

/// Kinds of action that can require a signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignedAction {
    /// Corrected values (`POST /api/v1/datapoints/corrections`).
    Corrections,
    /// Deleted data points, metrics, annotations, assets and roll-ups, and
    /// stored data compressed with a rule.
    Deletes,
    /// Server settings, alert rules and compression rules.
    Settings,
    /// Users, groups, metric access rules, API keys, limits and client
    /// certificate sign-in.
    Accounts,
    /// Applying a configuration backup or a database snapshot.
    Restores,
}

impl SignedAction {
    pub const ALL: [SignedAction; 5] = [
        SignedAction::Corrections,
        SignedAction::Deletes,
        SignedAction::Settings,
        SignedAction::Accounts,
        SignedAction::Restores,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            SignedAction::Corrections => "corrections",
            SignedAction::Deletes => "deletes",
            SignedAction::Settings => "settings",
            SignedAction::Accounts => "accounts",
            SignedAction::Restores => "restores",
        }
    }

    pub fn parse(s: &str) -> Option<SignedAction> {
        SignedAction::ALL.into_iter().find(|a| a.as_str() == s)
    }
}

/// A signature as recorded with the action's audit event. Never changed
/// after it is stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature {
    /// `admin` or `user:<name>`, as the event's actor.
    pub signer: String,
    /// Sign-in name.
    pub user: String,
    /// The signer's full name as recorded on their account at signing.
    pub full_name: String,
    /// Milliseconds since the epoch.
    pub time: i64,
    pub meaning: String,
    pub reason: String,
    /// What was signed: `corrections`, `deletes`, ...
    pub action: SignedAction,
    /// SHA-256 (hex) of the change: method, path and request body.
    pub change_sha256: String,
    /// SHA-256 (hex) of every field above: shows whether the record was altered.
    pub seal: String,
}

impl Signature {
    /// The seal the fields should have.
    pub fn seal_of(&self) -> String {
        let text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            self.signer,
            self.user,
            self.full_name,
            self.time,
            self.meaning,
            self.reason,
            self.action.as_str(),
            self.change_sha256
        );
        Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The seal still matches the fields.
    pub fn intact(&self) -> bool {
        self.seal == self.seal_of()
    }

    /// One line for logs and CSV exports.
    pub fn summary(&self) -> String {
        format!("{} ({}) {}: {}", self.full_name, self.user, self.meaning, self.reason)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seals are stored for good: a changed formula would make every old
    /// signature look altered.
    #[test]
    fn stored_seals_stay_valid() {
        let s = Signature {
            signer: "user:bob".into(),
            user: "bob".into(),
            full_name: "Bob B".into(),
            time: 5,
            meaning: "Approved".into(),
            reason: "ok".into(),
            action: SignedAction::Deletes,
            change_sha256: "ab".into(),
            seal: "2e9b2cc1915d28a7c3568c3f0282a56cbfdbb6ec5184667cbd0c70d7d0b7630e".into(),
        };
        assert!(s.intact());
    }
}
