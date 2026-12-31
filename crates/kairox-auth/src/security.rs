//! Authentication and authorization for one node (ADR 0006, ADR 0014).
//!
//! - The admin password is mandatory. Until it is set, a one-time setup
//!   token is generated at start and written to the log; `setup` exchanges
//!   it for the password. Passwords are hashed with Argon2id.
//! - Local users sign in with a password (HTTP Basic, or a session cookie
//!   for the UI, valid 12 hours). A user is either an administrator (may do
//!   everything, like `admin`) or a regular user whose metric access comes
//!   from ACL rules for the user and its groups.
//! - API keys are 32 random bytes (`kx_` + base64url), shown once and stored
//!   as SHA-256. Each key has one or more rules, each a metric pattern with
//!   read, write or read_write (`plant1.*` write, `plant2.*` read); a key
//!   may do what any of its rules allows.
//! - Access modes ([`AccessMode`]): what anonymous clients may do, and
//!   which metrics ACL rules protect.
//!
//! Records are cached in memory and reloaded from the store every
//! [`RELOAD_EVERY`], so all nodes sharing a store converge.

use crate::acl::{AclRule, KeyRule, Subject, TagConditions, pattern_matches, tags_match, tags_text};
use crate::audit::{AuditEvent, AuditQuery, AuditStore, MemoryAuditStore};
use crate::store::SecretStore;
use crate::{AccessMode, Permission};
use argon2::password_hash::rand_core::{OsRng, RngCore};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use kairox_core::{Error, Result, Tags};
use kairox_storage::TagFilter;
pub use kairox_storage::scope::SeriesScope;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;

pub const ADMIN_USER: &str = "admin";
pub const MIN_PASSWORD_LEN: usize = 12;
pub const SESSION_TTL: Duration = Duration::from_secs(12 * 3600);
pub const RELOAD_EVERY: Duration = Duration::from_secs(30);
/// Longest a request waits for that.
const RELOAD_WAIT: Duration = Duration::from_secs(2);
/// A successful Basic login is remembered this long, so Argon2 does not run
/// on every request.
const BASIC_CACHE_TTL: Duration = Duration::from_secs(300);
/// [`RELOAD_EVERY`] until the records have been read once: nobody can sign in before.
const FIRST_LOAD_EVERY: Duration = Duration::from_secs(2);
/// What callers with credentials are told until then (HTTP 503).
pub const NOT_READY: &str =
    "KairoX has just started and has not read its users and API keys from the database yet; try again in a few seconds";

pub(crate) const KEY_ADMIN: &str = "admin";
pub(crate) const KEY_APIKEY: &str = "apikey/";
pub(crate) const KEY_USER: &str = "user/";
pub(crate) const KEY_GROUP: &str = "group/";
pub(crate) const KEY_ACL: &str = "acl/";
/// Cluster-wide settings: `setting/<settings key>` -> JSON value.
pub(crate) const KEY_SETTING: &str = "setting/";

/// Who is making a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
    Anonymous,
    /// The built-in `admin` account.
    Admin,
    /// A local user; `admin` users may do everything.
    User {
        name: String,
        admin: bool,
    },
    /// An API key and its rules (never empty: a key without limits has
    /// one rule for `*`).
    ApiKey {
        id: String,
        rules: Vec<KeyRule>,
    },
}

impl Principal {
    /// The built-in admin or an administrator user.
    pub fn is_admin(&self) -> bool {
        matches!(self, Principal::Admin | Principal::User { admin: true, .. })
    }

    /// The label stored on jobs and audit events: `admin`, `user:<name>`,
    /// `api_key:<id>` or `anonymous`.
    pub fn label(&self) -> String {
        match self {
            Principal::Admin => "admin".into(),
            Principal::User { name, .. } => format!("user:{name}"),
            Principal::ApiKey { id, .. } => format!("api_key:{id}"),
            Principal::Anonymous => "anonymous".into(),
        }
    }
}

/// What a request needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Version, health, login: always allowed.
    Nothing,
    /// Any user, administrator or API key, whatever the access mode: the
    /// web UI's own endpoints (jobs, load history). Never anonymous.
    SignedIn,
    Read,
    Write,
    Admin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthError {
    /// No or bad credentials: HTTP 401.
    Unauthenticated(String),
    /// Valid credentials without the needed right: HTTP 403.
    Forbidden(String),
}

/// An API key as listed (never the secret).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApiKey {
    pub id: String,
    pub name: String,
    /// What the key may do on the metrics of `rules`. Keys made before
    /// rules existed have only `permission` and `metrics`; [`ApiKey::rules`]
    /// is filled from them when the key is read. For older clients,
    /// `permission` and `metrics` summarise the rules.
    pub permission: Permission,
    /// Every pattern of the rules; empty means every metric.
    #[serde(default)]
    pub metrics: Vec<String>,
    /// Pattern and permission pairs; a key may do what any of them allows.
    #[serde(default)]
    pub rules: Vec<KeyRule>,
    /// Milliseconds since the epoch.
    pub created: i64,
    /// When the key stops working (milliseconds since the epoch); `None`
    /// never. An expired key is refused with a message that says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<i64>,
    /// Hex SHA-256 of the full key.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub sha256: String,
}

impl ApiKey {
    /// Fill `rules` from `permission` and `metrics` for keys stored before
    /// rules existed.
    pub(crate) fn normalized(mut self) -> ApiKey {
        if self.rules.is_empty() {
            self.rules = if self.metrics.is_empty() {
                vec![KeyRule::new("*", self.permission)]
            } else {
                self.metrics.iter().map(|m| KeyRule::new(m.clone(), self.permission)).collect()
            };
        }
        self
    }
}

/// `permission` and `metrics` that summarise `rules` for older clients:
/// the widest permission and every pattern (none when one is `*`).
pub fn summarize_rules(rules: &[KeyRule]) -> (Permission, Vec<String>) {
    let read = rules.iter().any(|r| r.permission.allows(Permission::Read));
    let write = rules.iter().any(|r| r.permission.allows(Permission::Write));
    let permission = match (read, write) {
        (true, true) => Permission::ReadWrite,
        (false, true) => Permission::Write,
        _ => Permission::Read,
    };
    let metrics = if rules.iter().any(|r| r.pattern == "*" && r.tags.is_empty()) {
        vec![]
    } else {
        let mut m: Vec<String> = rules.iter().map(|r| r.pattern.clone()).collect();
        m.dedup();
        m
    };
    (permission, metrics)
}

#[derive(Serialize, Deserialize)]
struct AdminRecord {
    hash: String,
}

/// A local user as listed (never the password hash).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct User {
    pub name: String,
    /// Administrators may do everything the built-in admin can.
    #[serde(default)]
    pub admin: bool,
    #[serde(default)]
    pub groups: Vec<String>,
    /// A disabled user cannot sign in; its sessions end at once.
    #[serde(default)]
    pub disabled: bool,
    /// The person's full name, shown with their electronic signatures.
    #[serde(default)]
    pub full_name: String,
    /// Milliseconds since the epoch.
    pub created: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct UserRecord {
    #[serde(flatten)]
    pub user: User,
    pub hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Milliseconds since the epoch.
    pub created: i64,
}

#[derive(Default)]
pub(crate) struct Cache {
    pub admin_hash: Option<String>,
    /// SHA-256 of the key -> key.
    pub keys: HashMap<[u8; 32], ApiKey>,
    pub users: BTreeMap<String, UserRecord>,
    pub groups: BTreeMap<String, Group>,
    pub rules: Vec<AclRule>,
    /// Client-certificate login: CA and mode, and the mappings.
    pub cert: crate::cert::CertAuth,
    pub cert_maps: Vec<crate::cert::CertMapping>,
    /// Per-user, group and key limits.
    pub limits: BTreeMap<crate::limits::LimitTarget, crate::limits::LimitRecord>,
    /// Failed sign-ins and locks by account name ([`crate::lockout`]).
    pub locks: BTreeMap<String, crate::lockout::Lockout>,
    /// Cluster-wide settings (security policy) by settings key.
    pub settings: BTreeMap<String, serde_json::Value>,
    /// Records were read from the store at least once.
    pub loaded: bool,
}

impl Cache {
    /// Some rule names this metric (it is protected in mixed mode). KairoX's
    /// own metrics hold notes and corrections of every metric, so they are
    /// protected as soon as any metric is.
    fn protected(&self, metric: &str) -> bool {
        self.rules.iter().any(|r| r.matches(metric)) || (metric.starts_with("_kairox.") && !self.rules.is_empty())
    }

    /// The rules for the user or one of its groups that grant `perm` on
    /// `metric` (on some or all of its series).
    pub(crate) fn grants<'a>(
        &'a self,
        user: &'a str,
        metric: &'a str,
        perm: Permission,
    ) -> impl Iterator<Item = &'a AclRule> + 'a {
        let groups: &[String] = self.users.get(user).map(|u| u.user.groups.as_slice()).unwrap_or(&[]);
        self.rules.iter().filter(move |r| {
            let mine = match &r.subject {
                Subject::User(n) => n == user,
                Subject::Group(g) => groups.contains(g),
            };
            mine && r.permission.allows(perm) && r.matches(metric)
        })
    }

    /// Any rule lets the user or its groups write something.
    fn user_writes(&self, user: &str) -> bool {
        let groups: &[String] = self.users.get(user).map(|u| u.user.groups.as_slice()).unwrap_or(&[]);
        self.rules.iter().any(|r| {
            r.permission.allows(Permission::Write)
                && match &r.subject {
                    Subject::User(n) => n == user,
                    Subject::Group(g) => groups.contains(g),
                }
        })
    }

    /// Any rule of the user or its groups has tag conditions.
    fn user_has_tags(&self, user: &str) -> bool {
        let groups: &[String] = self.users.get(user).map(|u| u.user.groups.as_slice()).unwrap_or(&[]);
        self.rules.iter().any(|r| {
            !r.tags.is_empty()
                && match &r.subject {
                    Subject::User(n) => n == user,
                    Subject::Group(g) => groups.contains(g),
                }
        })
    }
}

fn filter_of(t: &crate::acl::TagConditions) -> TagFilter {
    TagFilter { tags: t.clone() }
}

/// Basic login: whose and since when.
type Logins = HashMap<[u8; 32], (String, Instant)>;

/// A UI session: whose, since when, and when its user was last active.
pub(crate) struct Session {
    pub user: String,
    pub created: Instant,
    pub active: Instant,
}

type Sessions = HashMap<[u8; 32], Session>;

/// A [`Session`] on disk between two processes, times in ms since the epoch.
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedSession {
    hash: [u8; 32],
    user: String,
    created_ms: u64,
    active_ms: u64,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedSessions {
    saved_ms: u64,
    sessions: Vec<SavedSession>,
}

fn unix_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

pub struct Security {
    pub(crate) mode: AccessMode,
    pub(crate) store: Arc<dyn SecretStore>,
    pub(crate) cache: RwLock<Cache>,
    /// Last reload attempt, successful or not.
    attempted: Mutex<Option<Instant>>,
    setup_token: Mutex<Option<String>>,
    pub(crate) sessions: Mutex<Sessions>,
    pub(crate) basic_ok: Mutex<Logins>,
    /// Shortest new password (`security.password_min_length`).
    min_password_len: AtomicUsize,
    /// Longest session, whatever the activity (seconds).
    session_max_secs: AtomicU64,
    /// A session ends after this long without user activity (seconds; 0: never).
    session_idle_secs: AtomicU64,
    /// Actions that need an electronic signature ([`crate::esign`]).
    pub(crate) esign: crate::esign::Policy,
    argon: Argon2<'static>,
    argon_slots: tokio::sync::Semaphore,
    audit: Arc<dyn AuditStore>,
    pub(crate) cert_infos: crate::cert::InfoCache,
    /// Some limit record exists ([`Security::limits_of`] fast path).
    pub(crate) any_limits: std::sync::atomic::AtomicBool,
    /// Account lockout rules and failures of names that are no account.
    pub(crate) lockout: crate::lockout::State,
    /// System use notification shown before sign-in (empty: none), and
    /// whether the person must accept it.
    login_banner: RwLock<(String, bool)>,
    /// Refuse a change when its audit event cannot be stored.
    audit_required: std::sync::atomic::AtomicBool,
    /// Longest life of a new API key in days (0: no limit).
    key_max_days: AtomicU64,
    /// Web addresses (`https://host:port`) besides the server's own that
    /// may send changes with the session cookie (reverse proxies).
    trusted_origins: RwLock<Vec<String>>,
    /// When connectors asked for access lately ([`crate::connreq`]); held
    /// while a request changes.
    pub(crate) asking: tokio::sync::Mutex<Vec<i64>>,
}

/// Concurrent Argon2 computations (19 MiB each).
const ARGON_PARALLEL: usize = 4;

/// A random id for an audit event written twice (pending, then its result).
pub fn random_id() -> String {
    random_token(12)
}

pub fn random_token(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    OsRng.fill_bytes(&mut b);
    URL_SAFE_NO_PAD.encode(b)
}

pub(crate) fn sha(data: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(data).into()
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// `2026-12-14 10:15 UTC`.
pub fn date_text(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms)
        .map(|t| t.strftime("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|_| ms.to_string())
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn parse<T: for<'de> Deserialize<'de>>(k: &str, v: &str) -> Option<T> {
    serde_json::from_str(v).map_err(|e| tracing::error!(key = %k, error = %e, "security: bad record")).ok()
}

impl Security {
    fn build(mode: AccessMode, store: Arc<dyn SecretStore>) -> Self {
        // OWASP 2023 Argon2id minimum: m=19 MiB, t=2, p=1. These are valid
        // parameters, so `Params::new` cannot fail.
        let params = Params::new(19 * 1024, 2, 1, None).unwrap_or_default();
        Security {
            mode,
            store,
            cache: RwLock::new(Cache::default()),
            attempted: Mutex::new(None),
            setup_token: Mutex::new(None),
            sessions: Mutex::new(HashMap::new()),
            basic_ok: Mutex::new(HashMap::new()),
            min_password_len: AtomicUsize::new(MIN_PASSWORD_LEN),
            session_max_secs: AtomicU64::new(SESSION_TTL.as_secs()),
            session_idle_secs: AtomicU64::new(0),
            esign: Default::default(),
            argon: Argon2::new(Algorithm::Argon2id, Version::V0x13, params),
            argon_slots: tokio::sync::Semaphore::new(ARGON_PARALLEL),
            audit: Arc::new(MemoryAuditStore::default()),
            cert_infos: Default::default(),
            any_limits: Default::default(),
            lockout: Default::default(),
            login_banner: RwLock::new((String::new(), false)),
            audit_required: Default::default(),
            key_max_days: AtomicU64::new(0),
            trusted_origins: RwLock::new(vec![]),
            asking: Default::default(),
        }
    }

    fn new_setup_token(&self) {
        let token = random_token(24);
        tracing::warn!(
            setup_token = %token,
            "no admin password is set: open the web UI, or POST /api/v1/auth/setup with this token, to set it"
        );
        *lock(&self.setup_token) = Some(token);
    }

    /// Load records from `store`. If no admin password is set yet, a setup
    /// token is generated and logged. If the store cannot be read (Cassandra
    /// down), the node starts anyway and retries every [`RELOAD_EVERY`];
    /// until then only open routes and anonymous access (where the mode
    /// allows it) work, and no setup token is issued.
    pub async fn open(mode: AccessMode, store: Arc<dyn SecretStore>) -> Self {
        let s = Self::build(mode, store);
        *lock(&s.attempted) = Some(Instant::now());
        if let Err(e) = s.reload().await {
            tracing::warn!(error = %e, "security records cannot be read yet; retrying");
        }
        s
    }

    /// Records kept in memory only, nothing set yet (tests, embedding).
    pub fn in_memory(mode: AccessMode) -> Self {
        let s = Self::build(mode, Arc::new(crate::store::MemorySecretStore::default()));
        s.cache.write().unwrap_or_else(|e| e.into_inner()).loaded = true;
        *lock(&s.attempted) = Some(Instant::now());
        s.new_setup_token();
        s
    }

    /// Where audit events go (default: the newest 10,000 in memory).
    pub fn with_audit(mut self, audit: Arc<dyn AuditStore>) -> Self {
        self.audit = audit;
        self
    }

    pub fn mode(&self) -> AccessMode {
        self.mode
    }

    pub(crate) fn read(&self) -> std::sync::RwLockReadGuard<'_, Cache> {
        self.cache.read().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn write(&self) -> std::sync::RwLockWriteGuard<'_, Cache> {
        self.cache.write().unwrap_or_else(|e| e.into_inner())
    }

    /// Records have been read from the store at least once.
    pub fn ready(&self) -> bool {
        self.read().loaded
    }

    pub fn admin_set(&self) -> bool {
        self.read().admin_hash.is_some()
    }

    /// The pending setup token, if the admin password is not set (tests and CLI).
    pub fn setup_token(&self) -> Option<String> {
        lock(&self.setup_token).clone()
    }

    /// Reload every record from the store.
    pub async fn reload(&self) -> Result<()> {
        let mut cache = Cache { loaded: true, ..Default::default() };
        for (k, v) in self.store.list().await? {
            if k == KEY_ADMIN {
                if let Some(a) = parse::<AdminRecord>(&k, &v) {
                    cache.admin_hash = Some(a.hash);
                }
            } else if k.starts_with(KEY_APIKEY) {
                if let Some(key) = parse::<ApiKey>(&k, &v) {
                    match unhex(&key.sha256) {
                        Some(h) => {
                            cache.keys.insert(h, key.normalized());
                        }
                        None => tracing::error!(key = %k, "security: bad api key hash"),
                    }
                }
            } else if k.starts_with(KEY_USER) {
                if let Some(u) = parse::<UserRecord>(&k, &v) {
                    cache.users.insert(u.user.name.clone(), u);
                }
            } else if k.starts_with(KEY_GROUP) {
                if let Some(g) = parse::<Group>(&k, &v) {
                    cache.groups.insert(g.name.clone(), g);
                }
            } else if k.starts_with(KEY_ACL) {
                if let Some(r) = parse::<AclRule>(&k, &v) {
                    cache.rules.push(r);
                }
            } else if let Some(name) = k.strip_prefix(crate::lockout::KEY_LOCKOUT) {
                if let Some(l) = parse::<crate::lockout::Lockout>(&k, &v) {
                    cache.locks.insert(name.to_string(), l);
                }
            } else if let Some(key) = k.strip_prefix(KEY_SETTING) {
                if let Some(v) = parse::<serde_json::Value>(&k, &v) {
                    cache.settings.insert(key.to_string(), v);
                }
            } else if !crate::limits::load(&mut cache, &k, &v) {
                crate::cert::load(&mut cache, &k, &v);
            }
        }
        cache.rules.sort_by(|a, b| (a.created, &a.id).cmp(&(b.created, &b.id)));
        cache.cert_maps.sort_by(|a, b| (a.created, &a.id).cmp(&(b.created, &b.id)));
        let admin_now_set = cache.admin_hash.is_some();
        self.any_limits.store(!cache.limits.is_empty(), std::sync::atomic::Ordering::Relaxed);
        *self.write() = cache;
        if admin_now_set {
            // Possibly set on another node.
            lock(&self.setup_token).take();
        } else if self.setup_token().is_none() {
            self.new_setup_token();
        }
        Ok(())
    }

    /// Settings kept cluster-wide in the security store (the security
    /// policy: signatures, passwords, sessions, lockout, ...), as last read.
    /// Every node reads them within [`RELOAD_EVERY`].
    pub fn shared_settings(&self) -> BTreeMap<String, serde_json::Value> {
        self.read().settings.clone()
    }

    /// Save cluster-wide settings (settings key -> value), one record each.
    pub async fn put_shared_settings(&self, values: &BTreeMap<String, serde_json::Value>) -> Result<()> {
        for (k, v) in values {
            let text = serde_json::to_string(v).map_err(|e| Error::Storage(e.to_string()))?;
            self.store.put(&format!("{KEY_SETTING}{k}"), &text).await?;
            self.write().settings.insert(k.clone(), v.clone());
        }
        Ok(())
    }

    /// Reload if the last attempt is older than [`RELOAD_EVERY`]. Only one
    /// caller reloads; the others keep using the cached records.
    ///
    /// Waits at most [`RELOAD_WAIT`]: a store that hangs must not hold up
    /// the request. The reload goes on, and the cached records serve
    /// meanwhile.
    pub async fn reload_if_stale(self: &Arc<Self>) {
        {
            let mut a = lock(&self.attempted);
            if a.is_some_and(|t| t.elapsed() < if self.ready() { RELOAD_EVERY } else { FIRST_LOAD_EVERY }) {
                return;
            }
            *a = Some(Instant::now());
        }
        let me = self.clone();
        let reload = tokio::spawn(async move {
            if let Err(e) = me.reload().await {
                tracing::warn!(error = %e, "security: reload failed; keeping cached records");
            }
        });
        if tokio::time::timeout(RELOAD_WAIT, reload).await.is_err() {
            tracing::warn!("security: the store is slow to answer; using cached records meanwhile");
        }
    }

    /// Argon2 needs 19 MiB and tens of milliseconds per call: run it on the
    /// blocking pool, at most [`ARGON_PARALLEL`] at a time, so a flood of
    /// login attempts cannot exhaust memory or stall the async workers.
    async fn argon<T: Send + 'static>(&self, f: impl FnOnce(&Argon2<'static>) -> T + Send + 'static) -> T {
        let _permit = self.argon_slots.acquire().await;
        let argon = self.argon.clone();
        match tokio::task::spawn_blocking(move || f(&argon)).await {
            Ok(v) => v,
            Err(e) => std::panic::resume_unwind(e.into_panic()),
        }
    }

    pub(crate) async fn hash_password(&self, password: &str) -> Result<String> {
        let password = password.to_string();
        self.argon(move |a| {
            let salt = SaltString::generate(&mut OsRng);
            a.hash_password(password.as_bytes(), &salt).map(|h| h.to_string())
        })
        .await
        .map_err(|e| Error::Storage(format!("argon2: {e}")))
    }

    pub(crate) async fn verify_hash(&self, hash: Option<String>, password: &str) -> bool {
        let Some(hash) = hash else {
            // Same work as a real check, so timing does not reveal whether
            // the user exists.
            let _ = self.hash_password(password).await;
            return false;
        };
        let password = password.to_string();
        self.argon(move |a| match PasswordHash::new(&hash) {
            Ok(h) => a.verify_password(password.as_bytes(), &h).is_ok(),
            Err(_) => false,
        })
        .await
    }

    /// The stored hash of an account that may sign in now.
    pub(crate) fn hash_of(&self, user: &str) -> Option<String> {
        let c = self.read();
        if user == ADMIN_USER {
            c.admin_hash.clone()
        } else {
            c.users.get(user).filter(|u| !u.user.disabled).map(|u| u.hash.clone())
        }
    }

    /// The principal of an account that may sign in now.
    pub(crate) fn account(&self, user: &str) -> Option<Principal> {
        if user == ADMIN_USER {
            return self.admin_set().then_some(Principal::Admin);
        }
        let c = self.read();
        let u = c.users.get(user).filter(|u| !u.user.disabled)?;
        Some(Principal::User { name: u.user.name.clone(), admin: u.user.admin })
    }

    pub(crate) fn check_new_password(&self, password: &str) -> std::result::Result<(), String> {
        let min = self.min_password_len();
        if password.chars().count() < min {
            return Err(format!("password must be at least {min} characters"));
        }
        if password.chars().count() > 1024 {
            return Err("password must be at most 1024 characters".into());
        }
        Ok(())
    }

    /// Shortest password accepted for new passwords.
    pub fn min_password_len(&self) -> usize {
        self.min_password_len.load(Relaxed)
    }

    /// Set the shortest password accepted from now on (at least 8).
    /// Existing passwords keep working.
    pub fn set_min_password_len(&self, n: usize) {
        self.min_password_len.store(n.max(8), Relaxed);
    }

    /// Session limits: the longest session, and the time without user
    /// activity after which it ends (zero: never). Apply to existing
    /// sessions at once.
    pub fn set_session_limits(&self, max: Duration, idle: Duration) {
        self.session_max_secs.store(max.as_secs().max(60), Relaxed);
        self.session_idle_secs.store(idle.as_secs(), Relaxed);
    }

    /// `(longest session, idle limit or zero)`.
    pub fn session_limits(&self) -> (Duration, Duration) {
        (
            Duration::from_secs(self.session_max_secs.load(Relaxed)),
            Duration::from_secs(self.session_idle_secs.load(Relaxed)),
        )
    }

    fn session_valid(&self, s: &Session) -> bool {
        let (max, idle) = self.session_limits();
        s.created.elapsed() < max && (idle.is_zero() || s.active.elapsed() < idle)
    }

    /// Record user activity on a session: the user was last active
    /// `idle_for` ago (the web UI reports how long since the last key
    /// press or click, so its own background refreshes do not count).
    pub fn session_activity(&self, session: &str, idle_for: Duration) {
        if let Some(s) = lock(&self.sessions).get_mut(&sha(session.as_bytes()))
            && let Some(at) = Instant::now().checked_sub(idle_for)
        {
            s.active = at;
        }
    }

    /// Whether `password` is `user`'s (an account that may sign in now).
    /// A wrong password waits half a second.
    pub async fn check_password(&self, user: &str, password: &str) -> bool {
        self.check_password_from(user, password, "").await.is_ok()
    }

    /// Like [`Security::check_password`], from the client address `source`:
    /// a wrong password counts towards the account lockout, and a locked
    /// account is refused without checking the password.
    pub async fn check_password_from(
        &self,
        user: &str,
        password: &str,
        source: &str,
    ) -> std::result::Result<(), AuthError> {
        let r = self.verify_user(user, password, source).await;
        if r.is_err() {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        r
    }

    /// The full name recorded for `user` (the name itself when none is).
    pub fn full_name(&self, user: &str) -> String {
        if user == ADMIN_USER {
            return "Built-in administrator".into();
        }
        self.read()
            .users
            .get(user)
            .map(|u| if u.user.full_name.trim().is_empty() { u.user.name.clone() } else { u.user.full_name.clone() })
            .unwrap_or_else(|| user.to_string())
    }

    async fn save_admin(&self, password: &str) -> Result<()> {
        let rec = AdminRecord { hash: self.hash_password(password).await? };
        self.store.put(KEY_ADMIN, &serde_json::to_string(&rec).map_err(|e| Error::Storage(e.to_string()))?).await?;
        self.write().admin_hash = Some(rec.hash);
        lock(&self.basic_ok).clear();
        Ok(())
    }

    /// End every session and remembered Basic login of `user`.
    pub(crate) fn end_logins(&self, user: &str) {
        lock(&self.sessions).retain(|_, s| s.user != user);
        lock(&self.basic_ok).retain(|_, (u, _)| u != user);
    }

    /// First start: set the admin password with the setup token.
    pub async fn setup(&self, token: &str, password: &str) -> std::result::Result<(), AuthError> {
        // Never overwrite a password set elsewhere: read the store first.
        self.reload().await.map_err(|e| AuthError::Forbidden(format!("security store unavailable: {e}")))?;
        let expected = self.setup_token();
        let Some(expected) = expected.filter(|_| !self.admin_set()) else {
            return Err(AuthError::Forbidden("the admin password is already set".into()));
        };
        if !bool::from(expected.as_bytes().ct_eq(token.as_bytes())) {
            tokio::time::sleep(Duration::from_millis(500)).await;
            return Err(AuthError::Unauthenticated("invalid setup token".into()));
        }
        self.check_new_password(password).map_err(AuthError::Forbidden)?;
        self.save_admin(password).await.map_err(|e| AuthError::Forbidden(e.to_string()))?;
        lock(&self.setup_token).take();
        tracing::info!("admin password set");
        Ok(())
    }

    /// Change your own password (needs the current one). Ends your other
    /// sessions.
    pub async fn change_password(
        &self,
        who: &Principal,
        current: &str,
        new: &str,
    ) -> std::result::Result<(), AuthError> {
        let name = match who {
            Principal::Admin => ADMIN_USER.to_string(),
            Principal::User { name, .. } => name.clone(),
            _ => return Err(AuthError::Forbidden("sign in with a user name and password first".into())),
        };
        match self.verify_user(&name, current, "").await {
            Ok(()) => {}
            Err(AuthError::Unauthenticated(m)) if m.contains("locked") => {
                tokio::time::sleep(Duration::from_millis(500)).await;
                return Err(AuthError::Unauthenticated(m));
            }
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(500)).await;
                return Err(AuthError::Unauthenticated("current password is wrong".into()));
            }
        }
        self.check_new_password(new).map_err(AuthError::Forbidden)?;
        if name == ADMIN_USER {
            self.save_admin(new).await.map_err(|e| AuthError::Forbidden(e.to_string()))?;
        } else {
            self.set_user_password(&name, new).await.map_err(|e| AuthError::Forbidden(e.to_string()))?;
        }
        self.end_logins(&name);
        tracing::info!(user = %name, "password changed; sessions ended");
        Ok(())
    }

    /// Sign in; returns a session token for the cookie.
    pub async fn login(&self, user: &str, password: &str) -> std::result::Result<String, AuthError> {
        self.login_from(user, password, "").await
    }

    /// Sign in from the client address `source` (for the account lockout
    /// and its audit events); returns a session token for the cookie. The
    /// server calls [`Security::reload_if_stale`] before it, as for every request.
    pub async fn login_from(&self, user: &str, password: &str, source: &str) -> std::result::Result<String, AuthError> {
        if let Err(e) = self.verify_user(user, password, source).await {
            tokio::time::sleep(Duration::from_millis(500)).await;
            return Err(e);
        }
        let token = random_token(32);
        let mut s = lock(&self.sessions);
        s.retain(|_, x| self.session_valid(x));
        let now = Instant::now();
        s.insert(sha(token.as_bytes()), Session { user: user.to_string(), created: now, active: now });
        Ok(token)
    }

    /// Write the sessions to `path`, for the process that replaces this one
    /// after a restart it asked for itself. Holds hashes of the tokens, not
    /// the tokens; [`Security::resume_sessions`] deletes the file.
    pub fn save_sessions(&self, path: &std::path::Path) -> std::io::Result<()> {
        let now = unix_ms();
        let ago = |t: Instant| now.saturating_sub(t.elapsed().as_millis() as u64);
        let sessions = lock(&self.sessions)
            .iter()
            .filter(|(_, s)| self.session_valid(s))
            .map(|(hash, s)| SavedSession {
                hash: *hash,
                user: s.user.clone(),
                created_ms: ago(s.created),
                active_ms: ago(s.active),
            })
            .collect();
        let text = serde_json::to_vec(&SavedSessions { saved_ms: now, sessions })?;
        let _ = std::fs::remove_file(path);
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        std::io::Write::write_all(&mut o.open(path)?, &text)
    }

    /// Take over the sessions a previous process left at `path` within the
    /// last 5 minutes, and delete the file. Returns how many.
    pub fn resume_sessions(&self, path: &std::path::Path) -> usize {
        let Ok(text) = std::fs::read(path) else { return 0 };
        // Used once: a file that cannot be deleted is not trusted.
        if std::fs::remove_file(path).is_err() {
            return 0;
        }
        let Ok(saved) = serde_json::from_slice::<SavedSessions>(&text) else { return 0 };
        let now = unix_ms();
        if now.saturating_sub(saved.saved_ms) > 5 * 60 * 1000 {
            return 0;
        }
        let at = |ms: u64| Instant::now().checked_sub(Duration::from_millis(now.saturating_sub(ms)));
        let mut sessions = lock(&self.sessions);
        let before = sessions.len();
        for s in saved.sessions {
            if let (Some(created), Some(active)) = (at(s.created_ms), at(s.active_ms)) {
                sessions.insert(s.hash, Session { user: s.user, created, active });
            }
        }
        sessions.len() - before
    }

    pub fn logout(&self, session: &str) {
        lock(&self.sessions).remove(&sha(session.as_bytes()));
    }

    /// Create an API key, optionally limited to metrics matching `metrics`.
    /// Returns the record and the secret (shown once).
    pub async fn create_key(
        &self,
        name: &str,
        permission: Permission,
        metrics: Vec<String>,
    ) -> Result<(ApiKey, String)> {
        let rules = if metrics.is_empty() {
            vec![KeyRule::new("*", permission)]
        } else {
            metrics.into_iter().map(|pattern| KeyRule::new(pattern, permission)).collect()
        };
        self.create_key_with_rules(name, rules).await
    }

    /// Create an API key with one or more rules (pattern and permission).
    /// Returns the record and the secret (shown once).
    pub async fn create_key_with_rules(&self, name: &str, rules: Vec<KeyRule>) -> Result<(ApiKey, String)> {
        self.create_key_expiring(name, rules, None).await
    }

    /// Create an API key that stops working at `expires` (milliseconds
    /// since the epoch; `None` never). Check `expires` first with
    /// [`Security::check_key_expiry`]. Returns the record and the secret
    /// (shown once).
    pub async fn create_key_expiring(
        &self,
        name: &str,
        rules: Vec<KeyRule>,
        expires: Option<i64>,
    ) -> Result<(ApiKey, String)> {
        let secret = format!("kx_{}", random_token(32));
        let h = sha(secret.as_bytes());
        let (permission, metrics) = summarize_rules(&rules);
        let key = ApiKey {
            id: hex(&h[..6]),
            name: name.to_string(),
            permission,
            metrics,
            rules,
            created: now_ms(),
            expires,
            sha256: hex(&h),
        };
        let rec = serde_json::to_string(&key).map_err(|e| Error::Storage(e.to_string()))?;
        self.store.put(&format!("{KEY_APIKEY}{}", key.id), &rec).await?;
        self.write().keys.insert(h, key.clone());
        Ok((ApiKey { sha256: String::new(), ..key }, secret))
    }

    pub fn list_keys(&self) -> Vec<ApiKey> {
        let mut v: Vec<ApiKey> =
            self.read().keys.values().map(|k| ApiKey { sha256: String::new(), ..k.clone().normalized() }).collect();
        v.sort_by(|a, b| (a.created, &a.name, &a.id).cmp(&(b.created, &b.name, &b.id)));
        v
    }

    /// Revoke a key by id. `Ok(false)` if there is no such key.
    pub async fn revoke_key(&self, id: &str) -> Result<bool> {
        let found = self.read().keys.values().any(|k| k.id == id);
        if !found {
            return Ok(false);
        }
        self.store.delete(&format!("{KEY_APIKEY}{id}")).await?;
        self.write().keys.retain(|_, k| k.id != id);
        if let Err(e) = self.delete_cert_mappings_of(&crate::cert::CertTarget::ApiKey(id.to_string())).await {
            tracing::warn!(error = %e, key = id, "certificate mappings of a revoked key were not deleted");
        }
        if let Err(e) = self.clear_limits(&crate::limits::LimitTarget::ApiKey(id.to_string())).await {
            tracing::warn!(error = %e, key = id, "limits of a revoked key were not deleted");
        }
        Ok(true)
    }

    /// Longest life of a new API key, in days (0: no limit). Keys that
    /// exist keep their expiry.
    pub fn set_key_max_days(&self, days: u64) {
        self.key_max_days.store(days, Relaxed);
    }

    pub fn key_max_days(&self) -> u64 {
        self.key_max_days.load(Relaxed)
    }

    /// Whether a new or changed key may expire at `expires`: in the future
    /// and, when a longest key life is set, within it (then a key must
    /// expire).
    pub fn check_key_expiry(&self, expires: Option<i64>) -> std::result::Result<(), String> {
        let now = now_ms();
        let max = self.key_max_days();
        match expires {
            Some(t) if t <= now => Err("the expiry date must be in the future".into()),
            None if max > 0 => Err(format!(
                "API keys must expire within {max} days (Settings, Security, Longest API key life): give an expiry date"
            )),
            Some(t) if max > 0 && t > now + max as i64 * 86_400_000 => Err(format!(
                "API keys must expire within {max} days: choose a date on or before {}",
                date_text(now + max as i64 * 86_400_000)
            )),
            _ => Ok(()),
        }
    }

    /// Rename a key or change its expiry (`Some(None)` removes it).
    /// `Ok(None)` if there is no such key. The expiry is checked with
    /// [`Security::check_key_expiry`] by the caller.
    pub async fn update_key(
        &self,
        id: &str,
        name: Option<&str>,
        expires: Option<Option<i64>>,
    ) -> Result<Option<ApiKey>> {
        let found = self.read().keys.iter().find(|(_, k)| k.id == id).map(|(h, k)| (*h, k.clone()));
        let Some((h, mut key)) = found else { return Ok(None) };
        if let Some(n) = name {
            key.name = n.to_string();
        }
        if let Some(e) = expires {
            key.expires = e;
        }
        let rec = serde_json::to_string(&key).map_err(|e| Error::Storage(e.to_string()))?;
        self.store.put(&format!("{KEY_APIKEY}{id}"), &rec).await?;
        self.write().keys.insert(h, key.clone());
        Ok(Some(ApiKey { sha256: String::new(), ..key.normalized() }))
    }

    fn key_principal(&self, secret: &str) -> std::result::Result<Principal, AuthError> {
        let h = sha(secret.as_bytes());
        let c = self.read();
        let k = c.keys.get(&h).ok_or_else(|| AuthError::Unauthenticated("invalid api key".into()))?;
        if let Some(t) = k.expires
            && t <= now_ms()
        {
            return Err(AuthError::Unauthenticated(format!(
                "api key {} ('{}') expired on {}: ask an administrator for a new key",
                k.id,
                k.name,
                date_text(t)
            )));
        }
        Ok(Principal::ApiKey { id: k.id.clone(), rules: k.clone().normalized().rules })
    }

    /// The principal of an API key by id (for the access check tool).
    pub fn key_by_id(&self, id: &str) -> Option<Principal> {
        self.read()
            .keys
            .values()
            .find(|k| k.id == id)
            .map(|k| Principal::ApiKey { id: k.id.clone(), rules: k.clone().normalized().rules })
    }

    /// The principal of a user by name, even when disabled (for the access
    /// check tool).
    pub fn user_principal(&self, name: &str) -> Option<Principal> {
        if name == ADMIN_USER {
            return Some(Principal::Admin);
        }
        self.read().users.get(name).map(|u| Principal::User { name: u.user.name.clone(), admin: u.user.admin })
    }

    /// Identify a request from its `Authorization` header and session cookie.
    pub async fn authenticate(
        &self,
        authorization: Option<&str>,
        session: Option<&str>,
    ) -> std::result::Result<Principal, AuthError> {
        self.authenticate_from(authorization, session, "").await
    }

    /// [`Security::authenticate`] for a client at address `source` (for the
    /// account lockout).
    pub async fn authenticate_from(
        &self,
        authorization: Option<&str>,
        session: Option<&str>,
        source: &str,
    ) -> std::result::Result<Principal, AuthError> {
        if let Some(h) = authorization {
            let (scheme, rest) = h.split_once(' ').unwrap_or((h, ""));
            let rest = rest.trim();
            if scheme.eq_ignore_ascii_case("bearer") {
                return self.key_principal(rest);
            }
            if scheme.eq_ignore_ascii_case("basic") {
                let decoded = STANDARD.decode(rest).ok().and_then(|b| String::from_utf8(b).ok());
                let Some((user, pass)) = decoded.as_deref().and_then(|d| d.split_once(':')) else {
                    return Err(AuthError::Unauthenticated("malformed basic credentials".into()));
                };
                // An API key may be sent as the Basic password (any user name),
                // for clients that only support Basic auth.
                if pass.starts_with("kx_") {
                    return self.key_principal(pass);
                }
                let fp = sha(format!("{user}\0{pass}").as_bytes());
                let cached = lock(&self.basic_ok)
                    .get(&fp)
                    .filter(|(_, t)| t.elapsed() < BASIC_CACHE_TTL)
                    .map(|(u, _)| u.clone());
                if let Some(p) = cached.and_then(|u| self.account(&u)) {
                    if let Some(until) = self.locked_until(user, source) {
                        return Err(AuthError::Unauthenticated(crate::lockout::locked_text(until)));
                    }
                    return Ok(p);
                }
                let checked = self.verify_user(user, pass, source).await;
                if checked.is_ok()
                    && let Some(p) = self.account(user)
                {
                    lock(&self.basic_ok).insert(fp, (user.to_string(), Instant::now()));
                    return Ok(p);
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
                return Err(match checked {
                    Err(e) => e,
                    Ok(()) => AuthError::Unauthenticated("invalid user name or password".into()),
                });
            }
            return Err(AuthError::Unauthenticated(format!("unsupported authorization scheme '{scheme}'")));
        }
        if let Some(s) = session {
            let user =
                lock(&self.sessions).get(&sha(s.as_bytes())).filter(|x| self.session_valid(x)).map(|x| x.user.clone());
            // A deleted or disabled account's session no longer works.
            if let Some(p) = user.and_then(|u| self.account(&u)) {
                return Ok(p);
            }
        }
        Ok(Principal::Anonymous)
    }

    /// May `p` do something that needs `need`? Metric-level rules are
    /// checked separately ([`Security::check_metrics`]).
    pub fn authorize(&self, p: &Principal, need: Need) -> std::result::Result<(), AuthError> {
        let allowed = match (p, need) {
            (_, Need::Nothing) | (Principal::Admin, _) => true,
            (Principal::User { admin, .. }, Need::Admin) => *admin,
            // Records without a metric of their own (assets, notes on every
            // metric, metadata) are for people who may write something.
            (Principal::User { name, admin }, Need::Write) => {
                *admin || self.mode != AccessMode::Authenticated || self.read().user_writes(name)
            }
            (Principal::User { .. }, _) => true,
            (Principal::ApiKey { .. }, Need::Admin) => false,
            (Principal::ApiKey { rules, .. }, Need::Read) => {
                rules.iter().any(|r| r.permission.allows(Permission::Read))
            }
            (Principal::ApiKey { rules, .. }, Need::Write) => {
                rules.iter().any(|r| r.permission.allows(Permission::Write))
            }
            (Principal::ApiKey { .. }, Need::SignedIn) => true,
            (Principal::Anonymous, Need::Admin | Need::SignedIn) => false,
            (Principal::Anonymous, _) => self.mode != AccessMode::Authenticated,
        };
        if allowed {
            Ok(())
        } else if *p == Principal::Anonymous {
            Err(AuthError::Unauthenticated("authentication required".into()))
        } else if need == Need::Admin {
            Err(AuthError::Forbidden("this needs an administrator".into()))
        } else if need == Need::Write && matches!(p, Principal::User { .. }) {
            Err(AuthError::Forbidden("no permission to write: your access rules only let you read".into()))
        } else {
            Err(AuthError::Forbidden(format!("{need:?} access denied")))
        }
    }

    /// `p` may `perm` every series of every metric (no per-metric check
    /// needed).
    pub fn unrestricted(&self, p: &Principal, perm: Permission) -> bool {
        let c = self.read();
        match p {
            Principal::Admin | Principal::User { admin: true, .. } => true,
            Principal::ApiKey { rules, .. } => {
                rules.iter().any(|r| r.pattern == "*" && r.tags.is_empty() && r.permission.allows(perm))
            }
            Principal::Anonymous => match self.mode {
                AccessMode::Passwordless => true,
                AccessMode::Mixed => c.rules.is_empty(),
                AccessMode::Authenticated => false,
            },
            Principal::User { name, .. } => match self.mode {
                AccessMode::Passwordless => true,
                AccessMode::Mixed if c.rules.is_empty() => true,
                _ => c.grants(name, "*", perm).any(|r| r.pattern == "*" && r.tags.is_empty()),
            },
        }
    }

    /// Some rule that applies to `p` has tag conditions, so its reads and
    /// writes must be checked series by series ([`Security::series_scope`]).
    pub fn has_tag_conditions(&self, p: &Principal) -> bool {
        match p {
            Principal::Admin | Principal::User { admin: true, .. } | Principal::Anonymous => false,
            Principal::ApiKey { rules, .. } => rules.iter().any(|r| !r.tags.is_empty()),
            Principal::User { name, .. } => self.mode != AccessMode::Passwordless && self.read().user_has_tags(name),
        }
    }

    fn scope_in(&self, c: &Cache, p: &Principal, metric: &str, perm: Permission) -> SeriesScope {
        let open = |c: &Cache| match self.mode {
            AccessMode::Passwordless => true,
            AccessMode::Mixed => !c.protected(metric),
            AccessMode::Authenticated => false,
        };
        match p {
            Principal::Admin | Principal::User { admin: true, .. } => SeriesScope::All,
            Principal::ApiKey { rules, .. } => SeriesScope::from_grants(
                rules
                    .iter()
                    .filter(|r| r.permission.allows(perm) && pattern_matches(&r.pattern, metric))
                    .map(|r| filter_of(&r.tags)),
            ),
            Principal::Anonymous if open(c) => SeriesScope::All,
            Principal::Anonymous => SeriesScope::Nothing,
            Principal::User { .. } if open(c) => SeriesScope::All,
            Principal::User { name, .. } => {
                SeriesScope::from_grants(c.grants(name, metric, perm).map(|r| filter_of(&r.tags)))
            }
        }
    }

    /// Which series of `metric` `p` may `perm` (read, or write and delete).
    pub fn series_scope(&self, p: &Principal, metric: &str, perm: Permission) -> SeriesScope {
        if self.unrestricted(p, perm) {
            return SeriesScope::All;
        }
        self.scope_in(&self.read(), p, metric, perm)
    }

    fn metric_allowed(&self, c: &Cache, p: &Principal, metric: &str, perm: Permission) -> bool {
        self.scope_in(c, p, metric, perm) != SeriesScope::Nothing
    }

    fn refusal(p: &Principal, m: &str, perm: Permission) -> AuthError {
        let what = if perm == Permission::Write { "write to" } else { "read" };
        if *p == Principal::Anonymous {
            AuthError::Unauthenticated(format!("metric '{m}' is protected: sign in to {what} it"))
        } else {
            // Streams of events and alarms use the metric rules under `event:<stream>`.
            AuthError::Forbidden(match m.strip_prefix("event:") {
                Some(stream) => format!("no permission to {what} event stream '{stream}'"),
                None => format!("no permission to {what} metric '{m}'"),
            })
        }
    }

    /// May `p` `perm` every one of `metrics` (at least some of its series,
    /// when rules have tag conditions)? The error names the first metric
    /// refused.
    pub fn check_metrics<'a>(
        &self,
        p: &Principal,
        metrics: impl IntoIterator<Item = &'a str>,
        perm: Permission,
    ) -> std::result::Result<(), AuthError> {
        if self.unrestricted(p, perm) {
            return Ok(());
        }
        let c = self.read();
        let mut seen = std::collections::HashSet::new();
        for m in metrics {
            if seen.insert(m) && !self.metric_allowed(&c, p, m, perm) {
                return Err(Self::refusal(p, m, perm));
            }
        }
        Ok(())
    }

    /// May `p` `perm` every one of these series (metric and tags)? Used for
    /// writes: a series outside the tag conditions of the caller's rules is
    /// refused, naming the metric and the tags.
    pub fn check_series<'a>(
        &self,
        p: &Principal,
        series: impl IntoIterator<Item = (&'a str, &'a Tags)>,
        perm: Permission,
    ) -> std::result::Result<(), AuthError> {
        if self.unrestricted(p, perm) {
            return Ok(());
        }
        let c = self.read();
        let mut scopes: HashMap<&str, SeriesScope> = HashMap::new();
        for (m, tags) in series {
            let scope = scopes.entry(m).or_insert_with(|| self.scope_in(&c, p, m, perm));
            match scope {
                SeriesScope::All => {}
                SeriesScope::Nothing => return Err(Self::refusal(p, m, perm)),
                SeriesScope::Only(_) if scope.allows(tags) => {}
                SeriesScope::Only(_) => {
                    let what = if perm == Permission::Write { "write to" } else { "read" };
                    let t = tags.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(", ");
                    return Err(AuthError::Forbidden(format!(
                        "no permission to {what} metric '{m}' with tags {{{t}}}: your rules allow only some tag values"
                    )));
                }
            }
        }
        Ok(())
    }

    /// The metrics of `names` that `p` may read (some series of).
    pub fn readable(&self, p: &Principal, mut names: Vec<String>) -> Vec<String> {
        if !self.unrestricted(p, Permission::Read) {
            let c = self.read();
            names.retain(|m| self.metric_allowed(&c, p, m, Permission::Read));
        }
        names
    }

    /// Explain what `p` may do with `metric`, or with one series of it
    /// when `tags` is given.
    pub fn explain(&self, p: &Principal, metric: &str, tags: Option<&Tags>) -> Explanation {
        let c = self.read();
        let scope = |perm| {
            if self.unrestricted(p, perm) { SeriesScope::All } else { self.scope_in(&c, p, metric, perm) }
        };
        let (rs, ws) = (scope(Permission::Read), scope(Permission::Write));
        let ok = |s: &SeriesScope| match tags {
            Some(t) => s.allows(t),
            None => *s != SeriesScope::Nothing,
        };
        let only = |s: &SeriesScope| match s {
            SeriesScope::Only(fs) => Some(fs.iter().map(|f| f.tags.clone()).collect::<Vec<TagConditions>>()),
            _ => None,
        };
        let rule_text = |r: &AclRule| {
            let cond =
                if r.tags.is_empty() { String::new() } else { format!(" for series with {}", tags_text(&r.tags)) };
            format!("rule '{}' for {} ({}){cond}", r.pattern, r.subject, permission_text(r.permission))
        };
        // The rule that grants `perm` on the series asked about (or on any
        // series, without tags), preferring one without tag conditions.
        let rule = |perm| match p {
            Principal::User { name, .. } => c
                .grants(name, metric, perm)
                .filter(|r| tags.is_none_or(|t| tags_match(&r.tags, t)))
                .min_by_key(|r| !r.tags.is_empty())
                .map(rule_text),
            _ => None,
        };
        let open = match self.mode {
            AccessMode::Passwordless => "the access mode is passwordless, so every metric is open".to_string(),
            AccessMode::Mixed if !c.protected(metric) => {
                "no rule names this metric, so in mixed mode it is open to everyone".to_string()
            }
            AccessMode::Mixed => "rules name this metric, so it is protected".to_string(),
            AccessMode::Authenticated => "authenticated mode: only rules grant access".to_string(),
        };
        let why = match p {
            Principal::Admin => "the built-in admin may do everything".to_string(),
            Principal::User { admin: true, .. } => "administrators may do everything".to_string(),
            Principal::ApiKey { rules, .. } => {
                let pick = |perm| {
                    rules
                        .iter()
                        .filter(|r| {
                            r.permission.allows(perm)
                                && pattern_matches(&r.pattern, metric)
                                && tags.is_none_or(|t| tags_match(&r.tags, t))
                        })
                        .min_by_key(|r| !r.tags.is_empty())
                };
                match (pick(Permission::Read), pick(Permission::Write)) {
                    (None, None) => format!("no rule of the key matches; it has {}", key_rules_text(rules)),
                    (Some(r), Some(w)) if r == w => format!("granted by the key's rule {}", key_rule_text(r)),
                    (r, w) => [
                        r.map(|r| format!("read granted by the key's rule {}", key_rule_text(r))),
                        w.map(|w| format!("write granted by the key's rule {}", key_rule_text(w))),
                    ]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join("; "),
                }
            }
            Principal::Anonymous => open,
            Principal::User { .. } => match (rule(Permission::Read), rule(Permission::Write)) {
                (Some(r), Some(w)) if r == w => format!("granted by {r}"),
                (Some(r), Some(w)) => format!("read granted by {r}; write granted by {w}"),
                (Some(r), None) => format!("read granted by {r}; {open}"),
                (None, Some(w)) => format!("write granted by {w}; {open}"),
                (None, None) => format!("no rule for this user or its groups matches; {open}"),
            },
        };
        let mut notes = vec![why];
        if tags.is_none() {
            for (what, s) in [("read", &rs), ("write", &ws)] {
                if let SeriesScope::Only(fs) = s {
                    let list: Vec<String> = fs.iter().map(|f| tags_text(&f.tags)).collect();
                    notes.push(format!("{what} only series with {}", list.join(" or ")));
                }
            }
        }
        Explanation {
            read: ok(&rs),
            write: ok(&ws),
            read_tags: only(&rs),
            write_tags: only(&ws),
            reason: notes.join("; "),
        }
    }

    /// Record an audit event (also logged under the `audit` target). A
    /// failure to store it is logged, never returned.
    pub async fn audit(&self, e: AuditEvent) {
        let _ = self.try_audit(e).await;
    }

    /// Record an audit event and say whether it was stored (logged as an
    /// error when not).
    pub async fn try_audit(&self, e: AuditEvent) -> Result<()> {
        tracing::info!(
            target: "audit",
            actor = %e.actor, action = %e.action, target_name = %e.target,
            outcome = e.outcome.as_str(), detail = %e.detail, source = %e.source,
            "audit"
        );
        let r = self.audit.append(&e).await;
        if let Err(err) = &r {
            tracing::error!(error = %err, action = %e.action, "audit event could not be stored");
        }
        r
    }

    /// Refuse changes whose audit event cannot be stored
    /// (`security.audit_required`; IEC 62443-4-2 CR 2.10).
    pub fn set_audit_required(&self, on: bool) {
        self.audit_required.store(on, Relaxed);
    }

    pub fn audit_required(&self) -> bool {
        self.audit_required.load(Relaxed)
    }

    /// The system use notification shown before sign-in (empty: none),
    /// and whether the person must accept it to sign in.
    pub fn set_login_banner(&self, text: &str, must_accept: bool) {
        *self.login_banner.write().unwrap_or_else(|e| e.into_inner()) = (text.trim().to_string(), must_accept);
    }

    /// Web addresses besides the server's own whose pages may send changes
    /// with the session cookie (`https://historian.example.com`).
    pub fn set_trusted_origins(&self, origins: Vec<String>) {
        let v = origins.into_iter().map(|o| o.trim().trim_end_matches('/').to_ascii_lowercase()).collect();
        *self.trusted_origins.write().unwrap_or_else(|e| e.into_inner()) = v;
    }

    pub fn trusted_origins(&self) -> Vec<String> {
        self.trusted_origins.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The notice and the accept flag as set (even without text).
    pub fn login_banner_setting(&self) -> (String, bool) {
        self.login_banner.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// `(text, must accept)`; acceptance is only asked when there is text.
    pub fn login_banner(&self) -> (String, bool) {
        let (t, a) = self.login_banner.read().unwrap_or_else(|e| e.into_inner()).clone();
        let a = a && !t.is_empty();
        (t, a)
    }

    pub async fn audit_events(&self, q: &AuditQuery) -> Result<Vec<AuditEvent>> {
        self.audit.query(q).await
    }
}

/// What a user, key or anonymous client may do with a metric (or one
/// series of it), and why: the answer of the "test access" check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Explanation {
    pub read: bool,
    pub write: bool,
    /// When reading is limited to some series: the tag conditions, any of
    /// which a series must meet. `None`: every series (or none).
    pub read_tags: Option<Vec<TagConditions>>,
    pub write_tags: Option<Vec<TagConditions>>,
    pub reason: String,
}

/// `'plant1.*' write`, or `'plant1.*' write (site=plant1)`.
pub fn key_rule_text(r: &KeyRule) -> String {
    let cond = if r.tags.is_empty() { String::new() } else { format!(" ({})", tags_text(&r.tags)) };
    format!("'{}' {}{cond}", r.pattern, permission_text(r.permission))
}

/// `'plant1.*' write, 'plant2.*' read`.
pub fn key_rules_text(rules: &[KeyRule]) -> String {
    rules.iter().map(key_rule_text).collect::<Vec<_>>().join(", ")
}

pub fn permission_text(p: Permission) -> &'static str {
    match p {
        Permission::Read => "read",
        Permission::Write => "write",
        Permission::ReadWrite => "read and write",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MemorySecretStore;

    async fn sec(mode: AccessMode) -> Security {
        Security::open(mode, Arc::new(MemorySecretStore::default())).await
    }

    /// Hangs once `hang` is set, as a database does that no longer answers.
    #[derive(Default)]
    struct Hangs {
        inner: MemorySecretStore,
        hang: std::sync::atomic::AtomicBool,
    }

    #[async_trait::async_trait]
    impl SecretStore for Hangs {
        async fn list(&self) -> Result<Vec<(String, String)>> {
            while self.hang.load(std::sync::atomic::Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            self.inner.list().await
        }
        async fn put(&self, key: &str, value: &str) -> Result<()> {
            self.inner.put(key, value).await
        }
        async fn delete(&self, key: &str) -> Result<()> {
            self.inner.delete(key).await
        }
    }

    #[tokio::test]
    async fn a_store_that_hangs_does_not_hold_up_requests() {
        let store = Arc::new(Hangs::default());
        let s = Arc::new(Security::open(AccessMode::Authenticated, store.clone()).await);
        let other = Security::open(AccessMode::Authenticated, store.clone()).await;
        let (_, key) = other.create_key("late", Permission::Read, vec![]).await.unwrap();
        store.hang.store(true, std::sync::atomic::Ordering::Relaxed);
        *lock(&s.attempted) = None;
        let t = tokio::time::Instant::now();
        s.reload_if_stale().await;
        assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
        // The reload was not given up: it ends when the store answers.
        store.hang.store(false, std::sync::atomic::Ordering::Relaxed);
        tokio::time::sleep(Duration::from_secs(1)).await;
        s.authenticate(Some(&format!("Bearer {key}")), None).await.unwrap();
    }

    #[tokio::test]
    async fn sessions_survive_a_restart_once() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sessions");
        let store = Arc::new(MemorySecretStore::default());
        let password = random_token(12);
        let old = Security::open(AccessMode::Authenticated, store.clone()).await;
        old.setup(&old.setup_token().unwrap(), &password).await.unwrap();
        let session = old.login("admin", &password).await.unwrap();
        old.save_sessions(&file).unwrap();
        assert!(!std::fs::read_to_string(&file).unwrap().contains(&session), "the token itself is not written");

        let new = Security::open(AccessMode::Authenticated, store.clone()).await;
        assert_eq!(new.resume_sessions(&file), 1);
        assert_eq!(new.authenticate(None, Some(&session)).await.unwrap(), Principal::Admin);
        assert!(!file.exists());
        assert_eq!(new.resume_sessions(&file), 0, "used once");

        // Left behind long ago: not taken.
        old.save_sessions(&file).unwrap();
        let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        v["saved_ms"] = (unix_ms() - 6 * 60 * 1000).into();
        std::fs::write(&file, v.to_string()).unwrap();
        let late = Security::open(AccessMode::Authenticated, store).await;
        assert_eq!(late.resume_sessions(&file), 0);
    }

    #[tokio::test]
    async fn setup_login_and_password_change() {
        let s = sec(AccessMode::Passwordless).await;
        assert!(!s.admin_set());
        let token = s.setup_token().expect("token generated");
        assert!(matches!(s.setup("wrong", "long enough password").await, Err(AuthError::Unauthenticated(_))));
        assert!(matches!(s.setup(&token, "short").await, Err(AuthError::Forbidden(_))));
        s.setup(&token, "correct horse battery").await.unwrap();
        assert!(s.admin_set() && s.setup_token().is_none());
        assert!(s.setup(&token, "correct horse battery").await.is_err(), "setup only once");

        assert!(s.login("admin", "nope").await.is_err());
        let session = s.login("admin", "correct horse battery").await.unwrap();
        assert_eq!(s.authenticate(None, Some(&session)).await.unwrap(), Principal::Admin);
        let basic = format!("Basic {}", STANDARD.encode("admin:correct horse battery"));
        assert_eq!(s.authenticate(Some(&basic), None).await.unwrap(), Principal::Admin);

        s.change_password(&Principal::Admin, "correct horse battery", "another long password").await.unwrap();
        assert_eq!(s.authenticate(None, Some(&session)).await.unwrap(), Principal::Anonymous, "sessions ended");
        assert!(s.authenticate(Some(&basic), None).await.is_err(), "basic cache cleared");
        s.logout(&session);
    }

    #[tokio::test]
    async fn api_keys_and_modes() {
        let open = sec(AccessMode::Passwordless).await;
        assert!(open.authorize(&Principal::Anonymous, Need::Write).is_ok());
        assert!(open.authorize(&Principal::Anonymous, Need::Admin).is_err());

        let s = sec(AccessMode::Authenticated).await;
        assert!(matches!(s.authorize(&Principal::Anonymous, Need::Read), Err(AuthError::Unauthenticated(_))));
        assert!(s.authorize(&Principal::Anonymous, Need::Nothing).is_ok());
        // The UI's own endpoints need a sign-in even when data is open.
        assert!(matches!(open.authorize(&Principal::Anonymous, Need::SignedIn), Err(AuthError::Unauthenticated(_))));

        let (ro, ro_secret) = s.create_key("dashboards", Permission::Read, vec![]).await.unwrap();
        let (_, rw_secret) = s.create_key("collector", Permission::ReadWrite, vec![]).await.unwrap();
        assert!(ro.sha256.is_empty(), "hash not returned");
        let p = s.authenticate(Some(&format!("Bearer {ro_secret}")), None).await.unwrap();
        assert!(s.authorize(&p, Need::Read).is_ok());
        assert!(matches!(s.authorize(&p, Need::Write), Err(AuthError::Forbidden(_))));
        assert!(s.authorize(&p, Need::Admin).is_err());
        let basic = format!("Basic {}", STANDARD.encode(format!("x:{rw_secret}")));
        let p = s.authenticate(Some(&basic), None).await.unwrap();
        assert!(s.authorize(&p, Need::Write).is_ok());
        assert!(s.authenticate(Some("Bearer kx_nope"), None).await.is_err());

        assert_eq!(s.list_keys().len(), 2);
        assert!(s.revoke_key(&ro.id).await.unwrap());
        assert!(!s.revoke_key(&ro.id).await.unwrap());
        assert!(s.authenticate(Some(&format!("Bearer {ro_secret}")), None).await.is_err());
    }

    #[tokio::test]
    async fn key_limited_to_patterns() {
        let s = sec(AccessMode::Authenticated).await;
        let (_, secret) = s.create_key("line 1", Permission::Write, vec!["plant1.line1.*".into()]).await.unwrap();
        let p = s.authenticate(Some(&format!("Bearer {secret}")), None).await.unwrap();
        assert!(!s.unrestricted(&p, Permission::Write));
        assert!(s.check_metrics(&p, ["plant1.line1.temp", "plant1.line1.speed"], Permission::Write).is_ok());
        let e = s.check_metrics(&p, ["plant1.line1.temp", "plant1.line2.temp"], Permission::Write).unwrap_err();
        assert_eq!(e, AuthError::Forbidden("no permission to write to metric 'plant1.line2.temp'".into()));
        assert!(s.check_metrics(&p, ["plant1.line1.temp"], Permission::Read).is_err(), "write-only key");
    }

    #[tokio::test]
    async fn key_with_several_rules() {
        let s = sec(AccessMode::Authenticated).await;
        let rules = vec![KeyRule::new("metric1", Permission::Read), KeyRule::new("metric2", Permission::Write)];
        let (key, secret) = s.create_key_with_rules("mixed", rules).await.unwrap();
        assert_eq!((key.permission, key.metrics.len()), (Permission::ReadWrite, 2), "summary for old clients");
        let p = s.authenticate(Some(&format!("Bearer {secret}")), None).await.unwrap();
        assert!(s.authorize(&p, Need::Read).is_ok() && s.authorize(&p, Need::Write).is_ok());
        assert!(s.check_metrics(&p, ["metric1"], Permission::Read).is_ok());
        assert!(s.check_metrics(&p, ["metric1"], Permission::Write).is_err(), "metric1 is read only");
        assert!(s.check_metrics(&p, ["metric2"], Permission::Write).is_ok());
        assert!(s.check_metrics(&p, ["metric2"], Permission::Read).is_err(), "metric2 is write only");
        assert!(s.check_metrics(&p, ["metric3"], Permission::Read).is_err());
        assert_eq!(s.readable(&p, vec!["metric1".into(), "metric2".into()]), vec!["metric1".to_string()]);
        let e = s.explain(&p, "metric2", None);
        assert!(!e.read && e.write, "{}", e.reason);
    }

    #[tokio::test]
    async fn api_keys_expire() {
        let s = sec(AccessMode::Authenticated).await;
        let soon = now_ms() + 60_000;
        assert!(s.check_key_expiry(Some(now_ms() - 1)).is_err(), "in the past");
        assert!(s.check_key_expiry(None).is_ok() && s.check_key_expiry(Some(soon)).is_ok());
        let (key, secret) =
            s.create_key_expiring("meter", vec![KeyRule::new("*", Permission::Read)], Some(soon)).await.unwrap();
        assert_eq!(key.expires, Some(soon));
        let bearer = format!("Bearer {secret}");
        assert!(s.authenticate(Some(&bearer), None).await.is_ok());
        // Expired: refused with a message that says so.
        let past = now_ms() - 1000;
        s.update_key(&key.id, None, Some(Some(past))).await.unwrap().unwrap();
        let e = s.authenticate(Some(&bearer), None).await.unwrap_err();
        assert!(matches!(&e, AuthError::Unauthenticated(m) if m.contains("expired") && m.contains("meter")), "{e:?}");
        // Renamed and made unlimited again.
        let k = s.update_key(&key.id, Some("meter 2"), Some(None)).await.unwrap().unwrap();
        assert_eq!((k.name.as_str(), k.expires), ("meter 2", None));
        assert!(s.authenticate(Some(&bearer), None).await.is_ok());
        assert!(s.update_key("nope", None, None).await.unwrap().is_none());
        // A longest key life: new keys must expire within it.
        s.set_key_max_days(30);
        assert!(s.check_key_expiry(None).unwrap_err().contains("30 days"));
        assert!(s.check_key_expiry(Some(now_ms() + 31 * 86_400_000)).is_err());
        assert!(s.check_key_expiry(Some(now_ms() + 29 * 86_400_000)).is_ok());
        // Records survive a reload with their expiry.
        s.reload().await.unwrap();
        assert_eq!(s.list_keys()[0].expires, None);
    }

    #[tokio::test]
    async fn old_key_records_get_rules() {
        let store: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
        // A key stored before rules existed: permission and metrics only.
        let old = format!(
            r#"{{"id":"abc","name":"old","permission":"write","metrics":["a.*"],"created":1,"sha256":"{}"}}"#,
            "00".repeat(32)
        );
        store.put("apikey/abc", &old).await.unwrap();
        let s = Security::open(AccessMode::Authenticated, store).await;
        let k = &s.list_keys()[0];
        assert_eq!(k.rules, vec![KeyRule::new("a.*", Permission::Write)]);
    }

    #[tokio::test]
    async fn records_survive_reopen() {
        let store: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
        let s = Security::open(AccessMode::Authenticated, store.clone()).await;
        s.setup(&s.setup_token().unwrap(), "correct horse battery").await.unwrap();
        s.create_key("k", Permission::Write, vec!["a.*".into()]).await.unwrap();
        let s2 = Security::open(AccessMode::Authenticated, store).await;
        assert!(s2.admin_set() && s2.setup_token().is_none());
        assert!(s2.login("admin", "correct horse battery").await.is_ok());
        assert_eq!(s2.list_keys()[0].metrics, vec!["a.*".to_string()]);
    }
}
