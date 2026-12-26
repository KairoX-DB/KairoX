//! In-app alerts on the Monitor page: threshold rules on the node readings
//! the server already collects (disk, memory and CPU use from [`crate::stats`],
//! the WAL backlog and storage state from the storage metrics, and in a
//! cluster which members are alive, from gossip).
//!
//! | Endpoint                                  | Needs   | Notes                                     |
//! |-------------------------------------------|---------|-------------------------------------------|
//! | `GET  /api/v1/alerts`                     | sign-in | `?state=active\|history\|all&limit=&since=` |
//! | `POST /api/v1/alerts/{id}/acknowledge`    | sign-in | `{note}`; audited                         |
//! | `GET  /api/v1/alerts/rules`               | sign-in | the rules in force                        |
//! | `PUT  /api/v1/alerts/rules`               | admin   | `{rules: [...]}`, all or nothing          |
//! | `POST /api/v1/alerts/rules/reset`         | admin   | back to the built-in rules                |
//!
//! An alert is `firing` once its rule's condition has held for the rule's
//! `for_secs`, `acknowledged` once someone has acknowledged it with a note,
//! and `resolved` when the condition no longer holds. Every change is kept
//! in the alert's `events`, and `updated` says when it last changed, so a
//! later notifier (a webhook connector, V2) can poll `?since=` and deliver
//! each transition once. Alerts are only shown in the app: there is no
//! email or webhook.
//!
//! Records live in the metadata store (service `_alerts`): the rules under
//! `config/rules`, unresolved alerts under `active/<id>` and resolved ones
//! under `history/<id>` (the newest [`HISTORY_KEEP`], at most
//! [`HISTORY_DAYS`] days). Ids start with the zero-padded start time, so
//! they sort oldest first.
//!
//! In a cluster only the node holding the coordinator lease evaluates the
//! rules (with every member's gossiped readings), so an alert is never
//! raised twice. The evaluator keeps the alerts it raised in memory too: an
//! alert that the storage is down cannot be saved while it is down, but this
//! node still lists it.

use crate::{Caller, Ctx, errors, now_ms, storage_error};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;
use utoipa::ToSchema;

pub const SERVICE: &str = "_alerts";
const CONFIG: &str = "config";
const RULES_KEY: &str = "rules";
const ACTIVE: &str = "active";
const HISTORY: &str = "history";
/// Resolved alerts kept.
pub const HISTORY_KEEP: usize = 1000;
/// Days resolved alerts are kept.
pub const HISTORY_DAYS: i64 = 90;
/// How often the rules are evaluated.
pub const EVERY: Duration = Duration::from_secs(10);
/// An unresolved alert's latest value is saved at most this often.
const VALUE_SAVE_MS: i64 = 60_000;

/// What a rule watches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Reading {
    /// Disk holding the data directory, percent used.
    DiskPercent,
    /// Host memory, percent used.
    MemoryPercent,
    /// Host CPU, percent used.
    CpuPercent,
    /// WAL records not yet written to the database.
    WalBacklog,
    /// The database (Cassandra) does not accept writes. No threshold.
    StorageDown,
    /// A cluster member has not been heard from. No threshold.
    NodeDown,
}

impl Reading {
    /// A plain yes/no condition, without a threshold.
    pub fn is_condition(self) -> bool {
        matches!(self, Reading::StorageDown | Reading::NodeDown)
    }

    fn is_percent(self) -> bool {
        matches!(self, Reading::DiskPercent | Reading::MemoryPercent | Reading::CpuPercent)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Warning,
    Critical,
}

/// A threshold rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AlertRule {
    /// Letters, digits, `-` and `_`; unique.
    pub id: String,
    pub name: String,
    pub reading: Reading,
    /// Fires when the reading is above this (ignored for `storage_down` and `node_down`).
    #[serde(default)]
    pub threshold: f64,
    /// How long the condition must hold before the alert fires.
    #[serde(default)]
    pub for_secs: u64,
    pub severity: Severity,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

/// The rules used until an administrator changes them.
pub fn default_rules() -> Vec<AlertRule> {
    let r = |id: &str, name: &str, reading, threshold, for_secs, severity| AlertRule {
        id: id.into(),
        name: name.into(),
        reading,
        threshold,
        for_secs,
        severity,
        enabled: true,
    };
    vec![
        r("disk", "Disk almost full", Reading::DiskPercent, 85.0, 60, Severity::Warning),
        r("disk-critical", "Disk full", Reading::DiskPercent, 95.0, 0, Severity::Critical),
        r("memory", "Memory almost used up", Reading::MemoryPercent, 90.0, 300, Severity::Warning),
        r("cpu", "CPU busy", Reading::CpuPercent, 90.0, 600, Severity::Warning),
        r("wal-backlog", "Data waiting to be stored", Reading::WalBacklog, 1_000_000.0, 120, Severity::Warning),
        r("storage-down", "Database unreachable", Reading::StorageDown, 0.0, 30, Severity::Critical),
        r("node-down", "Server down", Reading::NodeDown, 0.0, 30, Severity::Critical),
    ]
}

/// Problems with a rule list, or `Ok`.
pub fn check_rules(rules: &[AlertRule]) -> Result<(), String> {
    if rules.len() > 200 {
        return Err("at most 200 rules".into());
    }
    let mut seen = std::collections::HashSet::new();
    for r in rules {
        if r.id.is_empty()
            || r.id.len() > 64
            || !r.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(format!("rule id '{}': use 1 to 64 letters, digits, '-' or '_'", r.id));
        }
        if !seen.insert(r.id.as_str()) {
            return Err(format!("rule id '{}' is used twice", r.id));
        }
        if r.name.trim().is_empty() || r.name.len() > 200 {
            return Err(format!("rule '{}': give a name of up to 200 characters", r.id));
        }
        if !r.threshold.is_finite() {
            return Err(format!("rule '{}': threshold must be a number", r.id));
        }
        if r.reading.is_percent() && !(0.0..100.0).contains(&r.threshold) {
            return Err(format!("rule '{}': a percentage threshold must be from 0 to 99", r.id));
        }
        if r.reading == Reading::WalBacklog && r.threshold < 0.0 {
            return Err(format!("rule '{}': threshold must not be negative", r.id));
        }
        if r.for_secs > 86_400 {
            return Err(format!("rule '{}': 'for' must be at most 86400 seconds (a day)", r.id));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlertState {
    Firing,
    Acknowledged,
    Resolved,
}

/// One change of an alert's state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AlertEvent {
    /// Milliseconds since the epoch.
    pub time: i64,
    pub state: AlertState,
    /// Who acknowledged (`user:<name>`, `admin`); empty for the server.
    #[serde(default)]
    pub by: String,
    #[serde(default)]
    pub note: String,
}

/// One alert: a rule whose condition held on one node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Alert {
    /// Start time (15 digits) and a random part: sorts oldest first.
    pub id: String,
    pub rule_id: String,
    pub rule_name: String,
    pub reading: Reading,
    pub severity: Severity,
    /// The server it is about (`local` on a single server).
    pub node: String,
    pub threshold: f64,
    /// The reading when the alert fired.
    pub value: f64,
    /// The newest reading (saved at most once a minute).
    pub last_value: f64,
    pub state: AlertState,
    /// When it fired, ms since the epoch.
    pub started: i64,
    /// Last change, ms since the epoch (for `?since=`).
    pub updated: i64,
    #[serde(default)]
    pub resolved: Option<i64>,
    #[serde(default)]
    pub acknowledged_by: Option<String>,
    #[serde(default)]
    pub acknowledged_at: Option<i64>,
    #[serde(default)]
    pub ack_note: Option<String>,
    /// Plain-English summary, e.g. "Disk on kairox-1 is 93% full (limit 85%)".
    pub message: String,
    /// Every state change, oldest first.
    #[serde(default)]
    pub events: Vec<AlertEvent>,
}

/// What a node reads now, for rule evaluation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NodeReading {
    pub node: String,
    pub alive: bool,
    pub disk: Option<f64>,
    pub memory: Option<f64>,
    pub cpu: Option<f64>,
    pub wal_backlog: Option<f64>,
    pub storage_ok: Option<bool>,
}

impl NodeReading {
    /// `(breached, value)` of `rule` on this node; `None` when not known.
    /// A node that is down is only judged by `node_down` (its other
    /// readings are stale).
    fn check(&self, rule: &AlertRule) -> Option<(bool, f64)> {
        let above = |v: Option<f64>| v.map(|v| (v > rule.threshold, v));
        if rule.reading == Reading::NodeDown {
            return Some((!self.alive, if self.alive { 0.0 } else { 1.0 }));
        }
        if !self.alive {
            return None;
        }
        match rule.reading {
            Reading::DiskPercent => above(self.disk),
            Reading::MemoryPercent => above(self.memory),
            Reading::CpuPercent => above(self.cpu),
            Reading::WalBacklog => above(self.wal_backlog),
            Reading::StorageDown => self.storage_ok.map(|ok| (!ok, if ok { 0.0 } else { 1.0 })),
            Reading::NodeDown => None,
        }
    }
}

fn message(rule: &AlertRule, node: &str, v: f64) -> String {
    let on = if node == "local" { "this server".to_string() } else { node.to_string() };
    match rule.reading {
        Reading::DiskPercent => format!("Disk on {on} is {v:.0}% full (limit {:.0}%)", rule.threshold),
        Reading::MemoryPercent => format!("Memory on {on} is {v:.0}% used (limit {:.0}%)", rule.threshold),
        Reading::CpuPercent => format!("CPU on {on} is {v:.0}% busy (limit {:.0}%)", rule.threshold),
        Reading::WalBacklog => {
            format!("{v:.0} records on {on} are waiting to be stored (limit {:.0})", rule.threshold)
        }
        Reading::StorageDown => format!("The database does not accept writes from {on}"),
        Reading::NodeDown => format!("Server {on} has not been heard from"),
    }
}

type Key = (String, String);

/// The evaluator's state. Only the node that evaluates holds any.
#[derive(Default)]
pub struct Evaluator {
    /// Unresolved alerts were read from the store since this node took over.
    loaded: bool,
    /// Conditions that hold but not yet for `for_secs`: since when.
    pending: HashMap<Key, i64>,
    /// Unresolved alerts, by rule and node.
    active: BTreeMap<Key, Alert>,
    /// Active alerts to save.
    dirty: std::collections::BTreeSet<Key>,
    /// Resolved alerts to move to the history.
    resolved: Vec<Alert>,
    /// Rules last read, for when the store cannot be read.
    rules: Option<Vec<AlertRule>>,
    last_prune: i64,
}

fn new_id(started: i64) -> String {
    format!("{started:015}-{}", kairox_jobs::random_hex(8))
}

impl Evaluator {
    fn resolve(&mut self, key: &Key, now: i64, note: &str) {
        if let Some(mut a) = self.active.remove(key) {
            a.state = AlertState::Resolved;
            a.resolved = Some(now);
            a.updated = now;
            a.events.push(AlertEvent { time: now, state: AlertState::Resolved, by: String::new(), note: note.into() });
            self.dirty.remove(key);
            self.resolved.push(a);
        }
    }

    /// Evaluate `rules` on `readings` at `now`.
    pub fn step(&mut self, rules: &[AlertRule], readings: &[NodeReading], now: i64) {
        let mut seen = std::collections::HashSet::new();
        for rule in rules.iter().filter(|r| r.enabled) {
            for n in readings {
                let Some((breached, v)) = n.check(rule) else { continue };
                let key = (rule.id.clone(), n.node.clone());
                seen.insert(key.clone());
                if !breached {
                    self.pending.remove(&key);
                    self.resolve(&key, now, "");
                    continue;
                }
                if let Some(a) = self.active.get_mut(&key) {
                    a.last_value = v;
                    if now - a.updated >= VALUE_SAVE_MS {
                        a.updated = now;
                        self.dirty.insert(key);
                    }
                    continue;
                }
                let since = *self.pending.entry(key.clone()).or_insert(now);
                if now - since >= rule.for_secs as i64 * 1000 {
                    self.pending.remove(&key);
                    let a = Alert {
                        id: new_id(now),
                        rule_id: rule.id.clone(),
                        rule_name: rule.name.clone(),
                        reading: rule.reading,
                        severity: rule.severity,
                        node: n.node.clone(),
                        threshold: rule.threshold,
                        value: v,
                        last_value: v,
                        state: AlertState::Firing,
                        started: now,
                        updated: now,
                        resolved: None,
                        acknowledged_by: None,
                        acknowledged_at: None,
                        ack_note: None,
                        message: message(rule, &n.node, v),
                        events: vec![AlertEvent {
                            time: now,
                            state: AlertState::Firing,
                            by: String::new(),
                            note: String::new(),
                        }],
                    };
                    tracing::warn!(alert = %a.message, rule = %rule.id, node = %n.node, "alert firing");
                    self.active.insert(key.clone(), a);
                    self.dirty.insert(key);
                }
            }
        }
        // Rules removed or turned off, and servers no longer reported.
        self.pending.retain(|k, _| seen.contains(k));
        let gone: Vec<Key> = self.active.keys().filter(|k| !seen.contains(*k)).cloned().collect();
        for k in gone {
            self.resolve(&k, now, "rule removed or turned off, or server no longer in the cluster");
        }
    }

    /// Merge the unresolved alerts in the store: adopt them after taking
    /// over, copy acknowledgements made on other nodes, and retire alerts
    /// this node no longer has.
    fn merge_stored(&mut self, stored: Vec<Alert>, now: i64) -> Vec<Alert> {
        let mut retire = Vec::new();
        if !self.loaded {
            for a in stored {
                let key = (a.rule_id.clone(), a.node.clone());
                match self.active.get(&key) {
                    // Raised here while the store could not be read: keep the older one.
                    Some(mine) if mine.started <= a.started => retire.push(a),
                    _ => {
                        if let Some(mine) = self.active.insert(key.clone(), a) {
                            retire.push(mine);
                        }
                    }
                }
            }
            self.loaded = true;
            return retire.into_iter().map(|mut a| close(&mut a, now)).collect();
        }
        for a in stored {
            let key = (a.rule_id.clone(), a.node.clone());
            match self.active.get_mut(&key) {
                Some(mine) if mine.id == a.id => {
                    if a.acknowledged_at.is_some() && mine.acknowledged_at.is_none() {
                        mine.state = AlertState::Acknowledged;
                        mine.acknowledged_by = a.acknowledged_by;
                        mine.acknowledged_at = a.acknowledged_at;
                        mine.ack_note = a.ack_note;
                        mine.updated = mine.updated.max(a.updated);
                        if let Some(e) = a.events.into_iter().find(|e| e.state == AlertState::Acknowledged) {
                            mine.events.push(e);
                        }
                    }
                }
                // Resolved here (perhaps acknowledged elsewhere meanwhile) or a duplicate.
                _ => retire.push(close(&mut a.clone(), now)),
            }
        }
        retire
    }
}

fn close(a: &mut Alert, now: i64) -> Alert {
    if a.state != AlertState::Resolved {
        a.state = AlertState::Resolved;
        a.resolved = Some(now);
        a.updated = now;
        a.events.push(AlertEvent { time: now, state: AlertState::Resolved, by: String::new(), note: String::new() });
    }
    a.clone()
}

/// The alert evaluator of one node.
#[derive(Default)]
pub struct Engine {
    state: tokio::sync::Mutex<Evaluator>,
}

async fn stored_alerts(store: &crate::AppState, part: &str) -> kairox_core::Result<Vec<Alert>> {
    let mut out = Vec::new();
    for id in store.meta_keys(SERVICE, part).await? {
        if let Some(a) = store.meta_get(SERVICE, part, &id).await?.and_then(|s| serde_json::from_str(&s).ok()) {
            out.push(a);
        }
    }
    Ok(out)
}

fn to_json(a: &impl Serialize) -> String {
    serde_json::to_string(a).unwrap_or_default()
}

/// The rules in force and whether they are the built-in ones.
pub async fn rules(store: &crate::AppState) -> kairox_core::Result<(Vec<AlertRule>, bool)> {
    match store.meta_get(SERVICE, CONFIG, RULES_KEY).await? {
        Some(s) => match serde_json::from_str(&s) {
            Ok(r) => Ok((r, false)),
            Err(e) => {
                tracing::error!("alert rules are unreadable, using the built-in ones: {e}");
                Ok((default_rules(), true))
            }
        },
        None => Ok((default_rules(), true)),
    }
}

impl Engine {
    /// Forget everything (another node evaluates now).
    pub async fn reset(&self) {
        *self.state.lock().await = Evaluator::default();
    }

    /// Unresolved alerts this node holds.
    pub async fn active(&self) -> Vec<Alert> {
        self.state.lock().await.active.values().cloned().collect()
    }

    /// One evaluation round: read the rules and stored alerts, evaluate,
    /// save the changes. Store errors are logged; unsaved changes are
    /// retried next round.
    pub async fn tick(&self, store: &crate::AppState, readings: &[NodeReading], now: i64) {
        let mut st = self.state.lock().await;
        let rules = match rules(store).await {
            Ok((r, _)) => {
                st.rules = Some(r.clone());
                r
            }
            Err(e) => {
                tracing::debug!("alerts: read rules: {e}");
                st.rules.clone().unwrap_or_else(default_rules)
            }
        };
        match stored_alerts(store, ACTIVE).await {
            Ok(stored) => {
                let retire = st.merge_stored(stored, now);
                st.resolved.extend(retire);
            }
            Err(e) => tracing::debug!("alerts: read active alerts: {e}"),
        }
        st.step(&rules, readings, now);
        // Save: resolved ones move to the history.
        let mut left = Vec::new();
        for a in std::mem::take(&mut st.resolved) {
            let ok = store.meta_put(SERVICE, HISTORY, &a.id, &to_json(&a)).await.is_ok()
                && store.meta_delete(SERVICE, ACTIVE, &a.id).await.is_ok();
            if !ok {
                left.push(a);
            }
        }
        st.resolved = left;
        let dirty: Vec<Key> = st.dirty.iter().cloned().collect();
        for k in dirty {
            let Some(a) = st.active.get(&k) else {
                st.dirty.remove(&k);
                continue;
            };
            if store.meta_put(SERVICE, ACTIVE, &a.id, &to_json(a)).await.is_ok() {
                st.dirty.remove(&k);
            }
        }
        if now - st.last_prune >= 3_600_000 {
            st.last_prune = now;
            if let Err(e) = prune(store, now).await {
                tracing::debug!("alerts: prune history: {e}");
            }
        }
    }

    /// Acknowledge an alert this node holds (the evaluator); `None` if it
    /// has none with that id, `Err` (who acknowledged) if already acknowledged.
    async fn acknowledge_local(&self, id: &str, by: &str, note: &str, now: i64) -> Option<Result<Alert, String>> {
        let mut st = self.state.lock().await;
        let key = st.active.iter().find(|(_, a)| a.id == id).map(|(k, _)| k.clone())?;
        let a = st.active.get_mut(&key)?;
        if a.state == AlertState::Acknowledged {
            return Some(Err(a.acknowledged_by.clone().unwrap_or_default()));
        }
        ack(a, by, note, now);
        let out = a.clone();
        st.dirty.insert(key);
        Some(Ok(out))
    }
}

fn ack(a: &mut Alert, by: &str, note: &str, now: i64) {
    a.state = AlertState::Acknowledged;
    a.acknowledged_by = Some(by.into());
    a.acknowledged_at = Some(now);
    a.ack_note = Some(note.into());
    a.updated = now;
    a.events.push(AlertEvent { time: now, state: AlertState::Acknowledged, by: by.into(), note: note.into() });
}

/// Drop resolved alerts beyond [`HISTORY_KEEP`] or older than [`HISTORY_DAYS`].
async fn prune(store: &crate::AppState, now: i64) -> kairox_core::Result<()> {
    let mut ids = store.meta_keys(SERVICE, HISTORY).await?;
    ids.sort();
    let cutoff = now - HISTORY_DAYS * 86_400_000;
    let excess = ids.len().saturating_sub(HISTORY_KEEP);
    for (i, id) in ids.iter().enumerate() {
        let started: i64 = id.split('-').next().and_then(|s| s.parse().ok()).unwrap_or(0);
        if i < excess || started < cutoff {
            store.meta_delete(SERVICE, HISTORY, id).await?;
        }
    }
    Ok(())
}

/// What this node reads now (and, in a cluster, what every member reported).
pub fn readings(api: &crate::Api) -> Vec<NodeReading> {
    let local = crate::cluster::node_stats(api);
    let pct = |used: u64, total: u64| (total > 0).then_some(used as f64 * 100.0 / total as f64);
    let host = api.stats.host_now();
    let backend = api.store.metrics();
    let get = |name: &str| backend.iter().find(|m| m.name == name).map(|m| m.value);
    let me = |node: String| NodeReading {
        node,
        alive: true,
        disk: pct(host.disk_used, host.disk_total),
        memory: pct(host.memory_used, host.memory_total),
        cpu: (host.cpus > 0).then_some(host.cpu),
        wal_backlog: get("kairox_wal_backlog_records"),
        storage_ok: Some(local.storage_ok),
    };
    let Some(c) = api.cluster() else { return vec![me("local".into())] };
    c.members()
        .into_iter()
        .enumerate()
        .filter(|(_, m)| !m.leaving)
        .map(|(i, m)| {
            if i == 0 {
                return me(m.id);
            }
            let s = &m.stats;
            NodeReading {
                node: m.id,
                alive: m.alive,
                disk: pct(s.disk_used, s.disk_total),
                memory: (s.memory > 0.0).then_some(s.memory),
                cpu: (s.memory > 0.0).then_some(s.cpu),
                wal_backlog: Some(s.wal_backlog as f64),
                storage_ok: Some(s.storage_ok),
            }
        })
        .collect()
}

/// Evaluate the rules every [`EVERY`] on this node while `leader` says it
/// leads (always on a single node).
pub fn spawn(api: Arc<crate::Api>, leader: Option<Arc<dyn Fn() -> bool + Send + Sync>>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Let the load sampler take its first readings.
        tokio::time::sleep(EVERY + Duration::from_secs(2)).await;
        let mut leading = false;
        loop {
            tick.tick().await;
            if leader.as_ref().is_some_and(|is_leader| !is_leader()) {
                if leading {
                    api.alerts.reset().await;
                    leading = false;
                }
                continue;
            }
            leading = true;
            let r = readings(&api);
            api.alerts.tick(&api.store, &r, now_ms()).await;
        }
    })
}

// ---- HTTP ------------------------------------------------------------------

pub fn routes(api: Ctx) -> Router {
    Router::new()
        .route("/api/v1/alerts", get(list))
        .route("/api/v1/alerts/rules", get(get_rules).put(put_rules))
        .route("/api/v1/alerts/rules/reset", post(reset_rules))
        .route("/api/v1/alerts/{id}/acknowledge", post(acknowledge))
        .with_state(api)
}

#[derive(Deserialize)]
pub struct ListParams {
    state: Option<String>,
    limit: Option<usize>,
    since: Option<i64>,
}

/// `GET /api/v1/alerts`
pub async fn list(State(api): State<Ctx>, Query(p): Query<ListParams>) -> Response {
    let which = p.state.as_deref().unwrap_or("active");
    if !matches!(which, "active" | "history" | "all") {
        return errors(StatusCode::BAD_REQUEST, vec!["state must be active, history or all".into()]);
    }
    let limit = p.limit.unwrap_or(200).clamp(1, HISTORY_KEEP);
    let mut warnings = Vec::new();
    let mut active: BTreeMap<String, Alert> = BTreeMap::new();
    match stored_alerts(&api.store, ACTIVE).await {
        Ok(v) => active.extend(v.into_iter().map(|a| (a.id.clone(), a))),
        Err(e) => warnings.push(format!("alerts could not be read from the database: {e}")),
    }
    // The evaluator's own copy is newer (and may not be saved yet).
    for a in api.alerts.active().await {
        active.insert(a.id.clone(), a);
    }
    let firing = active.values().filter(|a| a.state == AlertState::Firing).count();
    let acknowledged = active.values().filter(|a| a.state == AlertState::Acknowledged).count();
    let mut out: Vec<Alert> = Vec::new();
    if which != "history" {
        out.extend(active.into_values().rev());
    }
    if which != "active" {
        match api.store.meta_keys(SERVICE, HISTORY).await {
            Ok(mut ids) => {
                ids.sort();
                for id in ids.iter().rev().take(limit) {
                    if let Ok(Some(s)) = api.store.meta_get(SERVICE, HISTORY, id).await
                        && let Ok(a) = serde_json::from_str::<Alert>(&s)
                    {
                        out.push(a);
                    }
                }
            }
            Err(e) => warnings.push(format!("alert history could not be read: {e}")),
        }
    }
    if let Some(since) = p.since {
        out.retain(|a| a.updated >= since);
    }
    Json(json!({"alerts": out, "firing": firing, "acknowledged": acknowledged, "warnings": warnings})).into_response()
}

#[derive(Deserialize, ToSchema)]
pub struct Acknowledge {
    /// What is being done about it (required, up to 1,000 characters).
    pub note: String,
}

/// `POST /api/v1/alerts/{id}/acknowledge`
pub async fn acknowledge(State(api): State<Ctx>, caller: Caller, Path(id): Path<String>, body: Bytes) -> Response {
    let Ok(Acknowledge { note }) = serde_json::from_slice::<Acknowledge>(&body) else {
        return errors(StatusCode::BAD_REQUEST, vec!["send {\"note\": \"...\"}".into()]);
    };
    let note = note.trim().to_string();
    if note.is_empty() || note.chars().count() > 1000 {
        return errors(StatusCode::BAD_REQUEST, vec!["give a note of 1 to 1000 characters".into()]);
    }
    let by = caller.map(|c| c.0.label()).unwrap_or_else(|| "anonymous".into());
    let now = now_ms();
    let done =
        |a: &Alert| crate::auth::noted(Json(a).into_response(), Some(id.clone()), format!("{}: {note}", a.message));
    match api.alerts.acknowledge_local(&id, &by, &note, now).await {
        Some(Ok(a)) => {
            // Saved by the evaluator's next round; try now as well.
            let _ = api.store.meta_put(SERVICE, ACTIVE, &id, &to_json(&a)).await;
            return done(&a);
        }
        Some(Err(who)) => return errors(StatusCode::CONFLICT, vec![format!("already acknowledged by {who}")]),
        None => {}
    }
    let mut a: Alert = match api.store.meta_get(SERVICE, ACTIVE, &id).await {
        Ok(Some(s)) => match serde_json::from_str(&s) {
            Ok(a) => a,
            Err(e) => return crate::auth::internal(e),
        },
        Ok(None) => {
            let resolved = matches!(api.store.meta_get(SERVICE, HISTORY, &id).await, Ok(Some(_)));
            return if resolved {
                errors(StatusCode::CONFLICT, vec!["this alert is already resolved".into()])
            } else {
                errors(StatusCode::NOT_FOUND, vec![format!("no alert {id}")])
            };
        }
        Err(e) => return storage_error(e),
    };
    if a.state == AlertState::Acknowledged {
        return errors(
            StatusCode::CONFLICT,
            vec![format!("already acknowledged by {}", a.acknowledged_by.unwrap_or_default())],
        );
    }
    ack(&mut a, &by, &note, now);
    if let Err(e) = api.store.meta_put(SERVICE, ACTIVE, &id, &to_json(&a)).await {
        return storage_error(e);
    }
    done(&a)
}

/// `GET /api/v1/alerts/rules`
pub async fn get_rules(State(api): State<Ctx>) -> Response {
    match rules(&api.store).await {
        Ok((rules, builtin)) => Json(json!({"rules": rules, "builtin": builtin})).into_response(),
        Err(e) => storage_error(e),
    }
}

#[derive(Deserialize, ToSchema)]
pub struct RulesChange {
    pub rules: Vec<AlertRule>,
}

/// `PUT /api/v1/alerts/rules`
pub async fn put_rules(State(api): State<Ctx>, body: Bytes) -> Response {
    let change: RulesChange = match serde_json::from_slice(&body) {
        Ok(c) => c,
        Err(e) => return errors(StatusCode::BAD_REQUEST, vec![format!("Invalid rules: {e}")]),
    };
    if let Err(e) = check_rules(&change.rules) {
        return errors(StatusCode::BAD_REQUEST, vec![e]);
    }
    if let Err(e) = api.store.meta_put(SERVICE, CONFIG, RULES_KEY, &to_json(&change.rules)).await {
        return storage_error(e);
    }
    let detail = change
        .rules
        .iter()
        .map(|r| format!("{}{} {} {}s", if r.enabled { "" } else { "(off) " }, r.id, r.threshold, r.for_secs))
        .collect::<Vec<_>>()
        .join(", ");
    crate::auth::noted(
        Json(json!({"rules": change.rules, "builtin": false})).into_response(),
        Some("rules".into()),
        detail,
    )
}

/// `POST /api/v1/alerts/rules/reset`
pub async fn reset_rules(State(api): State<Ctx>) -> Response {
    if let Err(e) = api.store.meta_delete(SERVICE, CONFIG, RULES_KEY).await {
        return storage_error(e);
    }
    Json(json!({"rules": default_rules(), "builtin": true})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, disk: f64) -> NodeReading {
        NodeReading {
            node: name.into(),
            alive: true,
            disk: Some(disk),
            memory: Some(10.0),
            cpu: Some(5.0),
            wal_backlog: Some(0.0),
            storage_ok: Some(true),
        }
    }

    #[test]
    fn defaults_are_valid() {
        check_rules(&default_rules()).unwrap();
        let mut bad = default_rules();
        bad[1].id = bad[0].id.clone();
        assert!(check_rules(&bad).unwrap_err().contains("twice"));
        let mut bad = default_rules();
        bad[0].threshold = 120.0;
        assert!(check_rules(&bad).is_err());
        let mut bad = default_rules();
        bad[0].id = "a b".into();
        assert!(check_rules(&bad).is_err());
    }

    #[test]
    fn fires_after_for_and_resolves() {
        let rules = default_rules();
        let mut s = Evaluator { loaded: true, ..Default::default() };
        s.step(&rules, &[node("n1", 90.0)], 0);
        assert!(s.active.is_empty(), "disk rule waits 60 s");
        s.step(&rules, &[node("n1", 90.0)], 30_000);
        assert!(s.active.is_empty());
        s.step(&rules, &[node("n1", 91.0)], 60_000);
        assert_eq!(s.active.len(), 1);
        let a = s.active.values().next().unwrap();
        assert_eq!(a.state, AlertState::Firing);
        assert_eq!(a.rule_id, "disk");
        assert!(a.message.contains("91% full"), "{}", a.message);
        // A dip before `for` elapses starts the wait again.
        s.step(&rules, &[node("n1", 96.0)], 70_000);
        assert_eq!(s.active.len(), 2, "disk-critical fires at once");
        s.step(&rules, &[node("n1", 50.0)], 80_000);
        assert!(s.active.is_empty());
        assert_eq!(s.resolved.len(), 2);
        assert!(s.resolved.iter().all(|a| a.state == AlertState::Resolved && a.resolved == Some(80_000)));
    }

    #[test]
    fn node_down_and_storage_down() {
        let rules = default_rules();
        let mut s = Evaluator { loaded: true, ..Default::default() };
        let mut n2 = node("n2", 10.0);
        n2.alive = false;
        n2.disk = Some(99.0); // stale: ignored while down
        let mut n1 = node("n1", 10.0);
        n1.storage_ok = Some(false);
        s.step(&rules, &[n1.clone(), n2.clone()], 0);
        s.step(&rules, &[n1.clone(), n2.clone()], 31_000);
        let mut got: Vec<_> = s.active.keys().cloned().collect();
        got.sort();
        assert_eq!(got, vec![("node-down".to_string(), "n2".to_string()), ("storage-down".into(), "n1".into())]);
        // The server leaves the cluster: its alert resolves.
        s.step(&rules, &[n1], 40_000);
        assert_eq!(s.active.len(), 1);
    }

    #[test]
    fn disabled_rule_resolves_and_acks_merge() {
        let mut rules = default_rules();
        let mut s = Evaluator { loaded: true, ..Default::default() };
        s.step(&rules, &[node("n1", 99.0)], 0);
        let a = s.active.get(&("disk-critical".to_string(), "n1".to_string())).unwrap().clone();
        // Acknowledged on another node.
        let mut acked = a.clone();
        ack(&mut acked, "user:bob", "cleaning up", 5);
        let retire = s.merge_stored(vec![acked], 10);
        assert!(retire.is_empty());
        let mine = &s.active[&("disk-critical".to_string(), "n1".to_string())];
        assert_eq!(mine.state, AlertState::Acknowledged);
        assert_eq!(mine.ack_note.as_deref(), Some("cleaning up"));
        // A stored alert this node does not hold is retired.
        let mut stray = a.clone();
        stray.id = "000000000000001-x".into();
        assert_eq!(s.merge_stored(vec![stray], 11).len(), 1);
        rules.iter_mut().for_each(|r| r.enabled = false);
        s.step(&rules, &[node("n1", 99.0)], 20);
        assert!(s.active.is_empty());
        assert_eq!(s.resolved.len(), 1);
    }

    #[test]
    fn takeover_adopts_stored_alerts() {
        let rules = default_rules();
        let mut old = Evaluator { loaded: true, ..Default::default() };
        old.step(&rules, &[node("n1", 99.0)], 0);
        let stored: Vec<Alert> = old.active.values().cloned().collect();
        let mut new = Evaluator::default();
        assert!(new.merge_stored(stored.clone(), 100).is_empty());
        new.step(&rules, &[node("n1", 99.0)], 200);
        assert_eq!(new.active.len(), 1);
        assert_eq!(new.active.values().next().unwrap().id, stored[0].id, "no duplicate alert");
    }
}
