//! Server settings: view and change them from the UI (admin only).
//!
//! | Endpoint                         | Needs | Notes                                               |
//! |----------------------------------|-------|-----------------------------------------------------|
//! | `GET   /api/v1/settings`         | admin | schema and current values (secrets masked)          |
//! | `PATCH /api/v1/settings`         | admin | `{values: {key: value}}`; all or nothing            |
//! | `POST  /api/v1/settings/reset`   | admin | `{keys: [...]}`: back to the built-in defaults      |
//! | `POST  /api/v1/settings/actions/{id}` | admin | run a section's button (e.g. test a connection) with `{values}` as edited, unsaved |
//!
//! Where a value comes from, lowest to highest: the built-in default, the
//! config file (`kairox.toml`), changes saved here, then environment
//! variables. UI changes sit above the file so an admin's change always
//! takes effect without editing files; environment variables stay on top
//! because container platforms (Docker, Kubernetes) use them to pin a
//! node's identity, and such keys are shown locked.
//!
//! Changes are saved on this node in `<data_dir>/settings.json` (the data
//! directory itself is therefore read-only here), except cluster-wide
//! settings ([`SettingsService::set_shared`]: the security policy), which
//! are saved in the shared security store and apply on every node; they sit
//! above the file and this node's saved changes, below environment variables. Settings marked live are
//! applied at once through the callbacks registered with
//! [`SettingsService::on_change`]; the rest are reported as needing a restart.

use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use kairox_core::settings::{Problem, Registry, Setting, get_path, merged};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

/// Checks a whole merged config tree (keys that only make sense together,
/// files that must exist). Gets the keys being changed, so slow or
/// environment-specific checks can be limited to them.
pub type Check = Box<dyn Fn(&Value, &BTreeSet<String>) -> Vec<Problem> + Send + Sync>;
/// Applies a live setting's new value (`null` = unset).
pub type Apply = Box<dyn Fn(&Value) -> Result<(), String> + Send + Sync>;
/// Runs a section action on the merged config tree (with unsaved edits)
/// and returns its result as JSON.
pub type ActionFn = Box<dyn Fn(Value) -> futures::future::BoxFuture<'static, Value> + Send + Sync>;

const FILE_VERSION: u32 = 1;

/// Where cluster-wide settings are kept (the shared security store).
pub trait SharedLayer: Send + Sync {
    /// The store has been read at least once (values are meaningful).
    fn ready(&self) -> bool;
    /// Values saved cluster-wide, as last read: key -> value.
    fn values(&self) -> BTreeMap<String, Value>;
    /// Save these values cluster-wide.
    fn save(&self, values: BTreeMap<String, Value>) -> futures::future::BoxFuture<'_, Result<(), String>>;
}

impl SharedLayer for kairox_auth::Security {
    fn ready(&self) -> bool {
        kairox_auth::Security::ready(self)
    }
    fn values(&self) -> BTreeMap<String, Value> {
        self.shared_settings()
    }
    fn save(&self, values: BTreeMap<String, Value>) -> futures::future::BoxFuture<'_, Result<(), String>> {
        Box::pin(async move { self.put_shared_settings(&values).await.map_err(|e| e.to_string()) })
    }
}

/// The cluster-wide keys and their store.
struct Shared {
    keys: BTreeSet<String>,
    layer: Arc<dyn SharedLayer>,
    /// Values last applied, to see changes made on other nodes.
    seen: Mutex<BTreeMap<String, Value>>,
}

/// Layers below the UI's own changes, as read at start.
#[derive(Debug, Clone, Default)]
pub struct Layers {
    /// The config file as a JSON tree (empty object when there is none).
    pub file: Value,
    /// Config file path, for display.
    pub file_path: Option<PathBuf>,
    /// Values set by environment variables: key -> (variable, value).
    pub env: BTreeMap<String, (String, Value)>,
}

impl Layers {
    /// The environment layer as a plain key -> value map.
    pub fn env_values(&self) -> BTreeMap<String, Value> {
        self.env.iter().map(|(k, (_, v))| (k.clone(), v.clone())).collect()
    }
}

/// Where a value comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Default,
    File,
    Ui,
    /// Saved cluster-wide: the same on every node.
    Cluster,
    Env,
}

/// One setting with its current value, as served to the UI.
#[derive(Debug, Clone, Serialize)]
pub struct SettingView {
    #[serde(flatten)]
    pub setting: Setting,
    /// Value in effect; `null` for secrets (see `is_set`) and unset keys.
    pub value: Value,
    pub source: Source,
    /// Differs from the built-in default.
    pub modified: bool,
    /// Has a value (for secrets, whose value is never sent).
    pub is_set: bool,
    /// Changed since the server started, and needs a restart to apply.
    pub pending_restart: bool,
    /// Value in the config file, if any (masked for secrets).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_value: Option<Value>,
    /// Applies to every server of the cluster (saved in the shared store).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cluster_wide: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SettingsView {
    pub sections: Vec<kairox_core::settings::Section>,
    pub settings: Vec<SettingView>,
    /// Some saved change only applies after a restart.
    pub restart_required: bool,
    /// Where UI changes are saved.
    pub overrides_file: String,
    /// The config file, if one was read.
    pub config_file: Option<String>,
    /// Keys applied at once by the last change, if any.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub applied: Vec<String>,
}

/// Why a change was refused: per-key messages plus general ones.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Rejected {
    /// Every message, `key: message` for per-key ones (for simple clients).
    pub errors: Vec<String>,
    pub field_errors: BTreeMap<String, String>,
}

impl Rejected {
    fn from(problems: Vec<Problem>) -> Self {
        let mut r = Rejected::default();
        for p in problems {
            match p.key {
                Some(k) => {
                    r.errors.push(format!("{k}: {}", p.message));
                    r.field_errors.entry(k).or_insert(p.message);
                }
                None => r.errors.push(p.message),
            }
        }
        r
    }
}

#[derive(Serialize, Deserialize)]
struct OverridesFile {
    version: u32,
    values: BTreeMap<String, Value>,
}

/// The settings of one node: schema, layers, saved changes.
pub struct SettingsService {
    registry: Registry,
    layers: Layers,
    path: PathBuf,
    overrides: Mutex<BTreeMap<String, Value>>,
    /// Effective values when the server started.
    started: BTreeMap<String, Value>,
    check: Option<Check>,
    appliers: RwLock<HashMap<String, Apply>>,
    actions: RwLock<HashMap<String, Arc<ActionFn>>>,
    shared: std::sync::OnceLock<Shared>,
}

impl SettingsService {
    /// `overrides` are the UI changes in effect at start (from [`load_overrides`]).
    pub fn new(registry: Registry, layers: Layers, path: PathBuf, overrides: BTreeMap<String, Value>) -> Self {
        let mut s = SettingsService {
            registry,
            layers,
            path,
            overrides: Mutex::new(BTreeMap::new()),
            started: BTreeMap::new(),
            check: None,
            appliers: RwLock::new(HashMap::new()),
            actions: RwLock::new(HashMap::new()),
            shared: std::sync::OnceLock::new(),
        };
        s.started = s.registry.settings.iter().map(|d| (d.key.clone(), s.effective(d, &overrides).0)).collect();
        *s.overrides.get_mut().unwrap_or_else(|e| e.into_inner()) = overrides;
        s
    }

    /// Check the whole config before a change is saved.
    pub fn with_check(mut self, check: Check) -> Self {
        self.check = Some(check);
        self
    }

    /// Apply `key` live when it changes. Only settings not marked `restart`
    /// are applied; without a callback they are reported as needing a restart.
    pub fn on_change(&self, key: &str, apply: impl Fn(&Value) -> Result<(), String> + Send + Sync + 'static) {
        self.appliers.write().unwrap_or_else(|e| e.into_inner()).insert(key.into(), Box::new(apply));
    }

    /// Run `f` for the section action `id` (see `Registry::action`). It
    /// gets the whole config tree with the unsaved edits applied.
    pub fn on_action<F, Fut>(&self, id: &str, f: F)
    where
        F: Fn(Value) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Value> + Send + 'static,
    {
        let f: ActionFn = Box::new(move |tree| Box::pin(f(tree)));
        self.actions.write().unwrap_or_else(|e| e.into_inner()).insert(id.into(), Arc::new(f));
    }

    /// Run a section action with `values` as edited (checked like a
    /// change, never saved). `None` when no such action is registered.
    pub async fn run_action(&self, id: &str, values: BTreeMap<String, Value>) -> Option<Result<Value, Rejected>> {
        let f = self.actions.read().unwrap_or_else(|e| e.into_inner()).get(id).cloned()?;
        let checked = match self.validate(values) {
            Ok(c) => c,
            Err(r) => return Some(Err(r)),
        };
        let (shared, local): (BTreeMap<_, _>, BTreeMap<_, _>) =
            checked.into_iter().partition(|(k, _)| self.is_shared(k));
        let mut layer = self.overrides().clone();
        layer.extend(local);
        let mut sh = self.shared_layer();
        sh.extend(shared);
        let tree = merged(&self.layers.file, [&layer, &sh, &self.layers.env_values()]);
        Some(Ok(f(tree).await))
    }

    /// The value in effect for `key` (secrets included), or `None` for an unknown key.
    /// Whether an environment variable fixes this setting.
    pub fn env_locked(&self, key: &str) -> bool {
        self.layers.env.contains_key(key)
    }

    pub fn value(&self, key: &str) -> Option<Value> {
        let d = self.registry.get(key)?;
        Some(self.effective(d, &self.overrides().clone()).0)
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    fn overrides(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Value>> {
        self.overrides.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Value below the UI layer: the file's, else the default.
    fn below_ui(&self, d: &Setting) -> Value {
        get_path(&self.layers.file, &d.key).cloned().unwrap_or_else(|| d.default.clone())
    }

    fn effective(&self, d: &Setting, overrides: &BTreeMap<String, Value>) -> (Value, Source) {
        if let Some((_, v)) = self.layers.env.get(&d.key) {
            return (v.clone(), Source::Env);
        }
        if let Some(v) = self.shared_value(&d.key) {
            return (v, Source::Cluster);
        }
        if let Some(v) = overrides.get(&d.key) {
            return (v.clone(), Source::Ui);
        }
        match get_path(&self.layers.file, &d.key) {
            Some(v) => (v.clone(), Source::File),
            None => (d.default.clone(), Source::Default),
        }
    }

    fn needs_restart(&self, d: &Setting, now: &Value) -> bool {
        let live = !d.restart && self.appliers.read().unwrap_or_else(|e| e.into_inner()).contains_key(&d.key);
        !live && self.started.get(&d.key).is_some_and(|s| s != now)
    }

    /// Keep `keys` cluster-wide in `layer` (the shared security store)
    /// instead of this node's settings file. Values already saved there
    /// are applied at once; [`Self::refresh_shared`] applies later changes
    /// made on other nodes.
    pub fn set_shared(&self, keys: impl IntoIterator<Item = String>, layer: Arc<dyn SharedLayer>) {
        let keys: BTreeSet<String> = keys.into_iter().filter(|k| self.registry.get(k).is_some()).collect();
        let before: BTreeMap<String, Value> = keys.iter().filter_map(|k| Some((k.clone(), self.value(k)?))).collect();
        let _ = self.shared.set(Shared { keys, layer, seen: Mutex::new(BTreeMap::new()) });
        self.apply_shared(before);
    }

    /// Keys kept cluster-wide.
    pub fn shared_keys(&self) -> Vec<String> {
        self.shared.get().map(|s| s.keys.iter().cloned().collect()).unwrap_or_default()
    }

    fn is_shared(&self, key: &str) -> bool {
        self.shared.get().is_some_and(|s| s.keys.contains(key))
    }

    fn shared_value(&self, key: &str) -> Option<Value> {
        let s = self.shared.get()?;
        if !s.keys.contains(key) {
            return None;
        }
        s.layer.values().remove(key)
    }

    /// The cluster-wide values as a layer, for whole-config checks.
    fn shared_layer(&self) -> BTreeMap<String, Value> {
        match self.shared.get() {
            Some(s) => s.layer.values().into_iter().filter(|(k, _)| s.keys.contains(k)).collect(),
            None => BTreeMap::new(),
        }
    }

    /// Apply cluster-wide values that changed since last seen (made on
    /// another node). Returns the keys applied. Call after the shared
    /// store was read again.
    pub fn refresh_shared(&self) -> Vec<String> {
        let Some(s) = self.shared.get() else { return vec![] };
        let now = s.layer.values();
        let seen = s.seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let overrides = self.overrides().clone();
        // Value in force before the change: the one seen, else the local one.
        let before: BTreeMap<String, Value> = s
            .keys
            .iter()
            .filter(|k| now.get(*k) != seen.get(*k))
            .filter_map(|k| {
                let d = self.registry.get(k)?;
                let old = match (self.layers.env.get(k), seen.get(k)) {
                    (Some((_, v)), _) | (None, Some(v)) => v.clone(),
                    (None, None) => self.local_effective(d, &overrides),
                };
                Some((k.clone(), old))
            })
            .collect();
        self.apply_shared(before)
    }

    /// The value from env, this node's changes, the file or the default (no shared layer).
    fn local_effective(&self, d: &Setting, overrides: &BTreeMap<String, Value>) -> Value {
        if let Some((_, v)) = self.layers.env.get(&d.key) {
            return v.clone();
        }
        overrides.get(&d.key).cloned().unwrap_or_else(|| self.below_ui(d))
    }

    /// Run the appliers of shared keys whose value in force differs from `before`.
    fn apply_shared(&self, before: BTreeMap<String, Value>) -> Vec<String> {
        let Some(s) = self.shared.get() else { return vec![] };
        *s.seen.lock().unwrap_or_else(|e| e.into_inner()) =
            s.layer.values().into_iter().filter(|(k, _)| s.keys.contains(k)).collect();
        let appliers = self.appliers.read().unwrap_or_else(|e| e.into_inner());
        let mut applied = vec![];
        for (key, old) in before {
            let Some(new) = self.value(&key) else { continue };
            if new == old {
                continue;
            }
            if let Some(apply) = appliers.get(&key) {
                match apply(&new) {
                    Ok(()) => applied.push(key),
                    Err(e) => tracing::warn!(setting = %key, "could not apply the cluster-wide value: {e}"),
                }
            }
        }
        if !applied.is_empty() {
            tracing::info!(applied = ?applied, "cluster-wide settings applied");
        }
        applied
    }

    /// Copy this node's own values of cluster-wide keys (saved in the UI or
    /// set in the config file) into the shared store where it has none yet,
    /// so an upgrade keeps them. Does nothing until the store was read.
    pub async fn migrate_to_shared(&self) -> Result<Vec<String>, String> {
        let Some(s) = self.shared.get() else { return Ok(vec![]) };
        if !s.layer.ready() {
            return Err("the shared store has not been read yet".into());
        }
        let have = s.layer.values();
        let overrides = self.overrides().clone();
        let mut push = BTreeMap::new();
        for k in &s.keys {
            let Some(d) = self.registry.get(k) else { continue };
            if have.contains_key(k) || self.layers.env.contains_key(k) {
                continue;
            }
            let v = overrides.get(k).cloned().or_else(|| get_path(&self.layers.file, k).cloned());
            if let Some(v) = v.filter(|v| *v != d.default) {
                push.insert(k.clone(), v);
            }
        }
        if push.is_empty() {
            return Ok(vec![]);
        }
        let keys: Vec<String> = push.keys().cloned().collect();
        s.layer.save(push).await?;
        self.refresh_shared();
        tracing::info!(keys = ?keys, "this server's security policy settings are now cluster-wide");
        Ok(keys)
    }

    /// Change settings, cluster-wide ones in the shared store: every
    /// value is checked, then the whole config; nothing is saved unless all
    /// pass. Live settings are applied.
    pub async fn update_async(&self, values: BTreeMap<String, Value>) -> Result<SettingsView, Rejected> {
        let checked = self.validate(values)?;
        let (shared, local): (BTreeMap<_, _>, BTreeMap<_, _>) =
            checked.into_iter().partition(|(k, _)| self.is_shared(k));
        if shared.is_empty() {
            return self.commit(local);
        }
        let s = self.shared.get().expect("shared keys need the shared layer");
        if !s.layer.ready() {
            return Err(Rejected::from(vec![Problem::general(
                "Cluster-wide settings cannot be saved while the security store is unreachable; try again.",
            )]));
        }
        // The whole config as it will be, checked before anything is saved.
        if let Some(check) = &self.check {
            let mut next = self.overrides().clone();
            next.extend(local.clone());
            let mut sh = self.shared_layer();
            sh.extend(shared.clone());
            let tree = merged(&self.layers.file, [&next, &sh, &self.layers.env_values()]);
            let changed: BTreeSet<String> = shared.keys().chain(local.keys()).cloned().collect();
            let problems = check(&tree, &changed);
            if !problems.is_empty() {
                return Err(Rejected::from(problems));
            }
        }
        let before: BTreeMap<String, Value> = shared.keys().filter_map(|k| Some((k.clone(), self.value(k)?))).collect();
        s.layer.save(shared.clone()).await.map_err(|e| Rejected::from(vec![Problem::general(e)]))?;
        // This node's own saved value of a shared key no longer matters.
        {
            let mut guard = self.overrides();
            let mut next = guard.clone();
            next.retain(|k, _| !shared.contains_key(k));
            if next != *guard {
                save_overrides(&self.path, &next).map_err(|e| Rejected::from(vec![Problem::general(e)]))?;
                *guard = next;
            }
        }
        let mut applied = self.apply_shared(before);
        let mut view = if local.is_empty() { self.view() } else { self.commit(local)? };
        applied.append(&mut view.applied);
        tracing::info!(changed = ?shared.keys().collect::<Vec<_>>(), "cluster-wide settings changed");
        view.applied = applied;
        Ok(view)
    }

    /// [`Self::reset`] for the HTTP API: cluster-wide keys are reset everywhere.
    pub async fn reset_async(&self, keys: Vec<String>) -> Result<SettingsView, Rejected> {
        let values = self.reset_values(keys)?;
        self.update_async(values).await
    }

    /// Schema and current values; secrets masked.
    pub fn view(&self) -> SettingsView {
        let overrides = self.overrides().clone();
        let mut restart_required = false;
        let settings = self
            .registry
            .settings
            .iter()
            .map(|d| {
                let (value, source) = self.effective(d, &overrides);
                let pending_restart = self.needs_restart(d, &value);
                restart_required |= pending_restart;
                let mask = |v: Value| d.mask(&v);
                SettingView {
                    setting: d.clone(),
                    modified: value != d.default,
                    is_set: !value.is_null(),
                    pending_restart,
                    file_value: get_path(&self.layers.file, &d.key).cloned().map(mask),
                    value: mask(value),
                    source,
                    cluster_wide: self.is_shared(&d.key),
                }
            })
            .collect();
        SettingsView {
            sections: self.registry.sections.clone(),
            settings,
            restart_required,
            overrides_file: self.path.display().to_string(),
            config_file: self.layers.file_path.as_ref().map(|p| p.display().to_string()),
            applied: vec![],
        }
    }

    /// Change settings: every value is checked, then the whole config;
    /// nothing is saved unless all pass. Live settings are applied.
    pub fn update(&self, values: BTreeMap<String, Value>) -> Result<SettingsView, Rejected> {
        let checked = self.validate(values)?;
        self.commit(checked)
    }

    /// Check each value on its own; canonical values, or every problem.
    fn validate(&self, values: BTreeMap<String, Value>) -> Result<BTreeMap<String, Value>, Rejected> {
        let overrides = self.overrides().clone();
        let mut problems = vec![];
        let mut checked = BTreeMap::new();
        for (key, v) in values {
            let Some(d) = self.registry.get(&key) else {
                problems.push(Problem::at(&key, "Unknown setting."));
                continue;
            };
            if d.read_only {
                problems.push(Problem::at(&key, "This setting can only be changed in the config file."));
                continue;
            }
            if let Some((var, _)) = self.layers.env.get(&key) {
                problems.push(Problem::at(
                    &key,
                    format!("Set by the environment variable {var}; remove it there to change this here."),
                ));
                continue;
            }
            let v = d.keep_secrets(&v, &self.effective(d, &overrides).0);
            match d.check(&v) {
                Ok(v) => {
                    checked.insert(key, v);
                }
                Err(m) => problems.push(Problem::at(&key, m)),
            }
        }
        if problems.is_empty() { Ok(checked) } else { Err(Rejected::from(problems)) }
    }

    /// Put `keys` back to their built-in defaults (also over a value in the
    /// config file).
    pub fn reset(&self, keys: Vec<String>) -> Result<SettingsView, Rejected> {
        let values = self.reset_values(keys)?;
        self.update(values)
    }

    fn reset_values(&self, keys: Vec<String>) -> Result<BTreeMap<String, Value>, Rejected> {
        let mut values = BTreeMap::new();
        let mut problems = vec![];
        for key in keys {
            match self.registry.get(&key) {
                Some(d) => {
                    values.insert(key, d.default.clone());
                }
                None => problems.push(Problem::at(&key, "Unknown setting.")),
            }
        }
        if !problems.is_empty() {
            return Err(Rejected::from(problems));
        }
        Ok(values)
    }

    fn commit(&self, checked: BTreeMap<String, Value>) -> Result<SettingsView, Rejected> {
        let mut guard = self.overrides();
        let before = guard.clone();
        let mut next = before.clone();
        for (key, v) in &checked {
            let d = self.registry.get(key).expect("checked");
            // Keep only real changes: a value equal to what the layers below give is no override.
            if *v == self.below_ui(d) {
                next.remove(key);
            } else {
                next.insert(key.clone(), v.clone());
            }
        }
        let env = self.layers.env_values();
        if let Some(check) = &self.check {
            let tree = merged(&self.layers.file, [&next, &self.shared_layer(), &env]);
            let changed: BTreeSet<String> = checked.keys().cloned().collect();
            let problems = check(&tree, &changed);
            if !problems.is_empty() {
                return Err(Rejected::from(problems));
            }
        }
        if next != before {
            save_overrides(&self.path, &next).map_err(|e| Rejected::from(vec![Problem::general(e)]))?;
        }
        *guard = next.clone();
        drop(guard);
        let mut applied = vec![];
        let appliers = self.appliers.read().unwrap_or_else(|e| e.into_inner());
        for key in checked.keys() {
            let d = self.registry.get(key).expect("checked");
            let (old, new) = (self.effective(d, &before).0, self.effective(d, &next).0);
            if d.restart || old == new {
                continue;
            }
            if let Some(apply) = appliers.get(key) {
                match apply(&new) {
                    Ok(()) => applied.push(key.clone()),
                    Err(e) => tracing::warn!(setting = %key, "could not apply the new value at once: {e}"),
                }
            }
        }
        drop(appliers);
        tracing::info!(changed = ?checked.keys().collect::<Vec<_>>(), applied = ?applied, "settings changed");
        let mut view = self.view();
        view.applied = applied;
        Ok(view)
    }
}

/// Read saved UI changes. Unknown keys (from a newer version) and values
/// that no longer pass their checks are skipped with a warning each, so a
/// bad entry never stops the node from starting. A missing file is no change.
pub fn load_overrides(path: &Path, registry: &Registry) -> (BTreeMap<String, Value>, Vec<String>) {
    let mut warnings = vec![];
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (BTreeMap::new(), warnings),
        Err(e) => {
            warnings.push(format!("read {}: {e}; ignoring settings changed in the UI", path.display()));
            return (BTreeMap::new(), warnings);
        }
    };
    let file: OverridesFile = match serde_json::from_str(&text) {
        Ok(f) => f,
        Err(e) => {
            warnings.push(format!("parse {}: {e}; ignoring settings changed in the UI", path.display()));
            return (BTreeMap::new(), warnings);
        }
    };
    let mut out = BTreeMap::new();
    for (key, v) in file.values {
        match registry.get(&key) {
            None => warnings.push(format!("{}: unknown setting {key}, ignored", path.display())),
            Some(d) if d.read_only => warnings.push(format!("{}: {key} is read-only here, ignored", path.display())),
            Some(d) => match d.check(&v) {
                Ok(v) => {
                    out.insert(key, v);
                }
                Err(m) => warnings.push(format!("{}: {key}: {m} Ignored.", path.display())),
            },
        }
    }
    (out, warnings)
}

/// Write the UI changes atomically (temp file, then rename); readable by
/// the service user only, as it may hold secrets.
pub fn save_overrides(path: &Path, values: &BTreeMap<String, Value>) -> Result<(), String> {
    let text = serde_json::to_string_pretty(&OverridesFile { version: FILE_VERSION, values: values.clone() })
        .map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("save {}: {e}", path.display()))
}

// ---- HTTP ------------------------------------------------------------------

pub fn routes(svc: Arc<SettingsService>) -> Router {
    Router::new()
        .route("/api/v1/settings", get(show).patch(change))
        .route("/api/v1/settings/reset", post(reset))
        .route("/api/v1/settings/actions/{id}", post(action))
        .with_state(svc)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    values: BTreeMap<String, Value>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ActionBody {
    #[serde(default)]
    values: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reset {
    keys: Vec<String>,
}

fn bad_request(m: impl ToString) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "errors": [m.to_string()] }))).into_response()
}

fn outcome(r: Result<SettingsView, Rejected>) -> Response {
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(e)).into_response(),
    }
}

async fn show(State(svc): State<Arc<SettingsService>>) -> Response {
    Json(svc.view()).into_response()
}

async fn change(State(svc): State<Arc<SettingsService>>, body: Bytes) -> Response {
    match serde_json::from_slice::<Change>(&body) {
        Ok(c) if c.values.is_empty() => bad_request("Nothing to change: send {\"values\": {\"key\": value}}."),
        Ok(c) => outcome(svc.update_async(c.values).await),
        Err(e) => bad_request(format!("Invalid request: {e}")),
    }
}

async fn action(
    State(svc): State<Arc<SettingsService>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    body: Bytes,
) -> Response {
    let b = if body.is_empty() {
        ActionBody::default()
    } else {
        match serde_json::from_slice::<ActionBody>(&body) {
            Ok(b) => b,
            Err(e) => return bad_request(format!("Invalid request: {e}")),
        }
    };
    match svc.run_action(&id, b.values).await {
        None => (StatusCode::NOT_FOUND, Json(json!({ "errors": [format!("no such action: {id}")] }))).into_response(),
        Some(Ok(v)) => Json(v).into_response(),
        Some(Err(e)) => (StatusCode::BAD_REQUEST, Json(e)).into_response(),
    }
}

async fn reset(State(svc): State<Arc<SettingsService>>, body: Bytes) -> Response {
    match serde_json::from_slice::<Reset>(&body) {
        Ok(r) if r.keys.is_empty() => bad_request("Name the settings to reset: {\"keys\": [...]}."),
        Ok(r) => outcome(svc.reset_async(r.keys).await),
        Err(e) => bad_request(format!("Invalid request: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairox_core::settings::{Choice, Setting};
    use std::sync::atomic::{AtomicU64, Ordering};

    fn registry() -> Registry {
        let mut r = Registry::new();
        r.section("http", "Web", "")
            .add(Setting::address("http.listen", "Listen").default("0.0.0.0:8080").env("KAIROX_LISTEN"))
            .add(Setting::int("http.timeout", "Timeout", 1, 60).default(10).live())
            .add(Setting::int("http.cache", "Cache", 0, 100).default(50))
            .add(Setting::path("http.dir", "Dir").default("/var/lib/kairox").read_only());
        r.section("db", "Database", "")
            .add(Setting::choice(
                "db.backend",
                "Backend",
                vec![Choice::new("memory", "Memory", ""), Choice::new("cassandra", "Cassandra", "")],
            ))
            .add(Setting::text("db.user", "User").optional())
            .add(Setting::text("db.password", "Password").optional().secret());
        r.settings.iter_mut().find(|s| s.key == "db.backend").unwrap().default = json!("memory");
        r
    }

    fn service(dir: &Path, file: Value, env: &[(&str, &str, Value)]) -> SettingsService {
        let layers = Layers {
            file,
            file_path: None,
            env: env.iter().map(|(k, var, v)| (k.to_string(), (var.to_string(), v.clone()))).collect(),
        };
        let path = dir.join("settings.json");
        let (ov, warnings) = load_overrides(&path, &registry());
        assert!(warnings.is_empty(), "{warnings:?}");
        SettingsService::new(registry(), layers, path, ov)
    }

    fn get<'a>(v: &'a SettingsView, key: &str) -> &'a SettingView {
        v.settings.iter().find(|s| s.setting.key == key).unwrap()
    }

    fn vals(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
    }

    #[test]
    fn layers_and_sources() {
        let dir = tempfile::tempdir().unwrap();
        let file = json!({"http": {"cache": 70}, "db": {"password": "hunter2"}});
        let s = service(dir.path(), file, &[("http.listen", "KAIROX_LISTEN", json!("127.0.0.1:1"))]);
        let v = s.view();
        assert_eq!(
            (get(&v, "http.listen").source, &get(&v, "http.listen").value),
            (Source::Env, &json!("127.0.0.1:1"))
        );
        assert_eq!(get(&v, "http.cache").source, Source::File);
        assert!(get(&v, "http.cache").modified);
        assert_eq!(get(&v, "http.timeout").source, Source::Default);
        assert!(!get(&v, "http.timeout").modified);
        assert!(!v.restart_required);
    }

    #[test]
    fn secrets_are_masked() {
        let dir = tempfile::tempdir().unwrap();
        let s = service(dir.path(), json!({"db": {"password": "hunter2"}}), &[]);
        let text = serde_json::to_string(&s.view()).unwrap();
        assert!(!text.contains("hunter2"), "secret leaked: {text}");
        let p = s.view();
        assert!(get(&p, "db.password").is_set);
        let v = s.update(vals(&[("db.password", json!("s3cret"))])).unwrap();
        assert!(!serde_json::to_string(&v).unwrap().contains("s3cret"));
        // Saved on disk for the next start.
        assert!(std::fs::read_to_string(dir.path().join("settings.json")).unwrap().contains("s3cret"));
    }

    #[test]
    fn validation_is_all_or_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let s = service(dir.path(), json!({}), &[("http.listen", "KAIROX_LISTEN", json!("0.0.0.0:1"))]);
        let e = s
            .update(vals(&[
                ("http.cache", json!(20)),
                ("http.timeout", json!(0)),
                ("http.dir", json!("/x")),
                ("http.listen", json!("1.2.3.4:5")),
                ("nope", json!(1)),
            ]))
            .unwrap_err();
        assert_eq!(e.field_errors["http.timeout"], "Must be at least 1.");
        assert!(e.field_errors["http.dir"].contains("config file"));
        assert!(e.field_errors["http.listen"].contains("KAIROX_LISTEN"));
        assert_eq!(e.field_errors["nope"], "Unknown setting.");
        assert!(!e.field_errors.contains_key("http.cache"));
        assert_eq!(e.errors.len(), 4);
        assert!(!dir.path().join("settings.json").exists(), "nothing saved");
        assert_eq!(get(&s.view(), "http.cache").value, json!(50));
    }

    #[test]
    fn whole_config_check() {
        let dir = tempfile::tempdir().unwrap();
        let s = service(dir.path(), json!({}), &[]).with_check(Box::new(|tree, changed| {
            let mut p = vec![];
            if get_path(tree, "db.backend") == Some(&json!("cassandra")) && get_path(tree, "db.user").is_none() {
                p.push(Problem::at("db.user", "Cassandra needs a user."));
            }
            assert!(changed.contains("db.backend"));
            p
        }));
        let e = s.update(vals(&[("db.backend", json!("cassandra"))])).unwrap_err();
        assert_eq!(e.field_errors["db.user"], "Cassandra needs a user.");
        s.update(vals(&[("db.backend", json!("cassandra")), ("db.user", json!("k"))])).unwrap();
    }

    #[test]
    fn persistence_restart_and_reset() {
        let dir = tempfile::tempdir().unwrap();
        let file = json!({"http": {"cache": 70}});
        let s = service(dir.path(), file.clone(), &[]);
        let v = s.update(vals(&[("http.cache", json!(30)), ("db.user", json!("  kx "))])).unwrap();
        assert!(v.restart_required);
        assert!(get(&v, "http.cache").pending_restart);
        assert_eq!(get(&v, "db.user").value, json!("kx"));
        assert_eq!(get(&v, "http.cache").source, Source::Ui);

        // A new start reads the saved changes: nothing pending any more.
        let s2 = service(dir.path(), file.clone(), &[]);
        let v2 = s2.view();
        assert_eq!(get(&v2, "http.cache").value, json!(30));
        assert!(!v2.restart_required);

        // Reset goes to the built-in default, over the file's 70.
        let v3 = s2.reset(vec!["http.cache".into()]).unwrap();
        assert_eq!(get(&v3, "http.cache").value, json!(50));
        assert!(!get(&v3, "http.cache").modified);
        // Setting the file's own value again drops the override.
        s2.update(vals(&[("http.cache", json!(70))])).unwrap();
        let saved: OverridesFile =
            serde_json::from_str(&std::fs::read_to_string(dir.path().join("settings.json")).unwrap()).unwrap();
        assert_eq!(saved.values.keys().collect::<Vec<_>>(), vec!["db.user"]);
        assert!(s2.reset(vec!["nope".into()]).is_err());
    }

    #[test]
    fn live_settings_apply() {
        let dir = tempfile::tempdir().unwrap();
        let s = service(dir.path(), json!({}), &[]);
        let seen = Arc::new(AtomicU64::new(0));
        let seen2 = seen.clone();
        s.on_change("http.timeout", move |v| {
            seen2.store(v.as_u64().unwrap(), Ordering::Relaxed);
            Ok(())
        });
        let v = s.update(vals(&[("http.timeout", json!(42))])).unwrap();
        assert_eq!(seen.load(Ordering::Relaxed), 42);
        assert_eq!(v.applied, vec!["http.timeout".to_string()]);
        assert!(!v.restart_required);
    }

    #[tokio::test]
    async fn options_secrets_and_actions() {
        let dir = tempfile::tempdir().unwrap();
        let mut reg = registry();
        reg.section("jobs", "Jobs", "").action("echo", "Echo", "").add(Setting::options(
            "jobs.opts",
            "Options",
            &[],
            &["key"],
        ));
        let file = json!({"jobs": {"opts": {"region": "eu", "key": "hunter2"}}});
        let s = SettingsService::new(
            reg,
            Layers { file, ..Default::default() },
            dir.path().join("settings.json"),
            Default::default(),
        );
        let v = s.view();
        assert_eq!(get(&v, "jobs.opts").value, json!({"region": "eu", "key": null}));
        assert!(!serde_json::to_string(&v).unwrap().contains("hunter2"));
        // Masked map sent back with a change: the secret is kept.
        s.update(vals(&[("jobs.opts", json!({"region": "us", "key": null}))])).unwrap();
        s.on_action("echo", |tree| async move { get_path(&tree, "jobs.opts").cloned().unwrap_or_default() });
        let out = s.run_action("echo", vals(&[("jobs.opts", json!({"region": "ap", "key": null}))])).await;
        assert_eq!(out.unwrap().unwrap(), json!({"region": "ap", "key": "hunter2"}));
        let saved = s.run_action("echo", BTreeMap::new()).await.unwrap().unwrap();
        assert_eq!(saved, json!({"region": "us", "key": "hunter2"}), "without edits: the saved values");
        assert!(s.run_action("nope", BTreeMap::new()).await.is_none());
        assert!(s.run_action("echo", vals(&[("http.timeout", json!(0))])).await.unwrap().is_err());
    }

    #[test]
    fn bad_saved_entries_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            r#"{"version":1,"values":{"http.timeout":5000,"http.cache":5,"gone.key":1,"http.dir":"/x"}}"#,
        )
        .unwrap();
        let (ov, warnings) = load_overrides(&path, &registry());
        assert_eq!(ov, vals(&[("http.cache", json!(5))]));
        assert_eq!(warnings.len(), 3);
        std::fs::write(&path, "not json").unwrap();
        let (ov, warnings) = load_overrides(&path, &registry());
        assert!(ov.is_empty() && warnings.len() == 1);
    }
}
