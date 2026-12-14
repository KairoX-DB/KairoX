//! ACL rules: who (a user or a group) + metric pattern + permission.
//!
//! Rules only grant; nothing is denied by a rule. Which metrics a rule
//! protects depends on the access mode (see [`crate::AccessMode`]).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Tag conditions of a rule: for every tag key listed, a series must carry
/// one of the listed values (AND across keys, OR within a key), like a
/// query's tag filter. Empty: every series of the matching metrics.
pub type TagConditions = BTreeMap<String, Vec<String>>;

/// Most tag keys in one rule's conditions.
pub const MAX_TAG_KEYS: usize = 16;
/// Most values of one tag key in a rule's conditions.
pub const MAX_TAG_VALUES: usize = 100;

/// Check and tidy tag conditions typed by an admin: keys and values
/// trimmed, values de-duplicated and sorted.
pub fn check_tags(t: &TagConditions) -> Result<TagConditions, String> {
    if t.len() > MAX_TAG_KEYS {
        return Err(format!("a rule may have at most {MAX_TAG_KEYS} tag conditions"));
    }
    let mut out = TagConditions::new();
    for (k, vals) in t {
        let k = k.trim();
        if k.is_empty() || k.len() > 256 || k.chars().any(|c| c.is_control()) {
            return Err(format!("tag name '{k}' must be 1 to 256 characters without control characters"));
        }
        let mut vs: Vec<String> = vals.iter().map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).collect();
        vs.sort();
        vs.dedup();
        if vs.is_empty() {
            return Err(format!("give at least one value for tag '{k}'"));
        }
        if vs.len() > MAX_TAG_VALUES {
            return Err(format!("tag '{k}' may list at most {MAX_TAG_VALUES} values"));
        }
        if let Some(v) = vs.iter().find(|v| v.len() > 256 || v.chars().any(|c| c.is_control())) {
            return Err(format!("tag value '{v}' must be at most 256 characters without control characters"));
        }
        if out.insert(k.to_string(), vs).is_some() {
            return Err(format!("tag '{k}' is listed twice"));
        }
    }
    Ok(out)
}

/// `site=plant1|plant2, line=a`, or `every series` when empty.
pub fn tags_text(t: &TagConditions) -> String {
    if t.is_empty() {
        return "every series".into();
    }
    t.iter().map(|(k, v)| format!("{k}={}", v.join("|"))).collect::<Vec<_>>().join(", ")
}

/// Do the series' tags meet the conditions?
pub fn tags_match(cond: &TagConditions, tags: &kairox_core::Tags) -> bool {
    cond.iter().all(|(k, want)| tags.get(k).is_some_and(|v| want.iter().any(|w| w == v)))
}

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
    /// Only series with these tag values (empty: every series).
    #[serde(default)]
    pub tags: TagConditions,
}

impl KeyRule {
    /// A rule for every series of the metrics matching `pattern`.
    pub fn new(pattern: impl Into<String>, permission: Permission) -> Self {
        KeyRule { pattern: pattern.into(), permission, tags: TagConditions::new() }
    }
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
    /// Only series with these tag values (empty: every series).
    #[serde(default)]
    pub tags: TagConditions,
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
