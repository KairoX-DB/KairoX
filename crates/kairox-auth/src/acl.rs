//! ACL rules: who (a user or a group) + metric pattern + permission.
//!
//! Rules only grant; nothing is denied by a rule. Which metrics a rule
//! protects depends on the access mode (see [`crate::AccessMode`]).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    Read,
    Write,
    ReadWrite,
}

impl Permission {
    pub fn allows(self, wanted: Permission) -> bool {
        self == Permission::ReadWrite || self == wanted
    }
}

/// One rule of an API key: what it may do on the metrics matching
/// `pattern`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyRule {
    /// Exact name, `prefix.*` or a glob with `*`; `*` is every metric.
    pub pattern: String,
    pub permission: Permission,
}

/// `cpu.load` (exact), `app.payments.*` (prefix) or `*.latency` (glob, `*`
/// matches any run of characters including dots).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricPattern(String);

impl MetricPattern {
    pub fn new(p: impl Into<String>) -> Self {
        MetricPattern(p.into())
    }

    pub fn matches(&self, metric: &str) -> bool {
        pattern_matches(&self.0, metric)
    }
}

/// Does the pattern (exact, prefix `a.*` or glob `*.b`) match the metric?
pub fn pattern_matches(pattern: &str, metric: &str) -> bool {
    glob(pattern.as_bytes(), metric.as_bytes())
}

/// Check a pattern typed by an admin: 1 to 200 characters, no spaces or
/// control characters.
pub fn check_pattern(p: &str) -> Result<(), String> {
    if p.is_empty() || p.len() > 200 {
        return Err("a metric pattern must be 1 to 200 characters".into());
    }
    if p.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!("metric pattern '{p}' contains a space or control character"));
    }
    Ok(())
}

/// Iterative `*` glob match, linear in practice, no regex dependency.
fn glob(p: &[u8], s: &[u8]) -> bool {
    let (mut pi, mut si) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while si < s.len() {
        if pi < p.len() && p[pi] != b'*' && p[pi] == s[si] {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some(pi);
            mark = si;
            pi += 1;
        } else if let Some(st) = star {
            pi = st + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == b'*')
}

/// Who a rule is for.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum Subject {
    User(String),
    Group(String),
}

impl std::fmt::Display for Subject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Subject::User(n) => write!(f, "user {n}"),
            Subject::Group(n) => write!(f, "group {n}"),
        }
    }
}

/// One grant: `subject` may `permission` the metrics matching `pattern`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AclRule {
    pub id: String,
    pub subject: Subject,
    /// Exact name, `prefix.*` or a glob with `*`.
    pub pattern: String,
    pub permission: Permission,
    /// Milliseconds since the epoch.
    pub created: i64,
}

impl AclRule {
    pub fn matches(&self, metric: &str) -> bool {
        pattern_matches(&self.pattern, metric)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns() {
        assert!(MetricPattern::new("cpu.load").matches("cpu.load"));
        assert!(!MetricPattern::new("cpu.load").matches("cpu.load2"));
        assert!(MetricPattern::new("app.payments.*").matches("app.payments.latency.p99"));
        assert!(!MetricPattern::new("app.payments.*").matches("app.orders.count"));
        assert!(MetricPattern::new("*.latency").matches("svc.api.latency"));
        assert!(!MetricPattern::new("*.latency").matches("svc.latency.p99"));
        assert!(MetricPattern::new("*").matches("anything"));
        assert!(check_pattern("plant1.*").is_ok());
        assert!(check_pattern("").is_err() && check_pattern("a b").is_err());
    }

    #[test]
    fn permissions() {
        assert!(Permission::ReadWrite.allows(Permission::Write));
        assert!(!Permission::Read.allows(Permission::Write));
    }

    #[test]
    fn subject_json() {
        let s = serde_json::to_string(&Subject::Group("ops".into())).unwrap();
        assert_eq!(s, r#"{"kind":"group","name":"ops"}"#);
    }
}
