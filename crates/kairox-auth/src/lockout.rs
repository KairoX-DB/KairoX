//! Account lockout after repeated failed sign-ins (IEC 62443-4-2 CR 1.11).
//!
//! After `failures` wrong passwords for one account within `window` (UI
//! sign-ins, HTTP Basic, electronic signatures and password changes all
//! count), the account is locked for `lock`: its password is not even
//! checked until the lock ends or an administrator unlocks it. A correct
//! password clears the count. `failures = 0` turns the lockout off.
//!
//! State lives in the security store under `lockout/<name>`, so every node
//! of a cluster sees the same count and lock: a node reads the account's
//! record from the store before checking a password, and writes it after
//! a failure. Names that are not accounts are counted in this node's memory
//! only (so the store cannot be filled with made-up names), and answer the
//! same way, so a lock does not reveal whether an account exists.
//!
//! Recovery: a lock ends by itself after `lock`; an administrator unlocks
//! from the Users page (`DELETE /api/v1/lockouts/{name}`); the built-in
//! `admin` may always sign in from the server itself (a loopback address,
//! not through a proxy), where wrong passwords only slow down the next try;
//! and `kairox unlock <name>` on a server clears the record in the store.

use crate::audit::{AuditEvent, Outcome};
use crate::security::{ADMIN_USER, AuthError, Security, lock, now_ms};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

pub(crate) const KEY_LOCKOUT: &str = "lockout/";
/// Most names that are not accounts tracked in memory.
const MAX_UNKNOWN: usize = 10_000;

/// Failed attempts and the lock of one account.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lockout {
    /// The account name (`admin` for the built-in administrator).
    pub user: String,
    /// Times of the failed attempts in the current window (milliseconds
    /// since the epoch), oldest first.
    #[serde(default)]
    pub failures: Vec<i64>,
    /// Locked until then (milliseconds since the epoch); 0 or past: not locked.
    #[serde(default)]
    pub locked_until: i64,
    /// When the lock began (milliseconds since the epoch), 0 if never.
    #[serde(default)]
    pub locked_at: i64,
    /// Client address of the attempt that locked the account.
    #[serde(default)]
    pub source: String,
}

impl Lockout {
    pub fn locked(&self, now: i64) -> bool {
        self.locked_until > now
    }
}

/// The lockout rules and the names that are not accounts.
pub(crate) struct State {
    failures: AtomicU64,
    window_secs: AtomicU64,
    lock_secs: AtomicU64,
    unknown: Mutex<HashMap<String, Lockout>>,
    /// Tries for the built-in admin from this server itself since the last
    /// right password, and when the last one was.
    local_admin: Mutex<(u64, Option<Instant>)>,
}

impl Default for State {
    fn default() -> Self {
        State {
            failures: AtomicU64::new(DEFAULT_FAILURES),
            window_secs: AtomicU64::new(DEFAULT_WINDOW.as_secs()),
            lock_secs: AtomicU64::new(DEFAULT_LOCK.as_secs()),
            unknown: Mutex::new(HashMap::new()),
            local_admin: Mutex::new((0, None)),
        }
    }
}

pub const DEFAULT_FAILURES: u64 = 5;
pub const DEFAULT_WINDOW: Duration = Duration::from_secs(15 * 60);
pub const DEFAULT_LOCK: Duration = Duration::from_secs(15 * 60);

/// After too many wrong passwords for the built-in admin on the server
/// itself, one try is checked this often.
const LOCAL_ADMIN_EVERY: Duration = Duration::from_secs(10);

/// The message a locked account gets.
pub fn locked_text(until: i64) -> String {
    let mins = ((until - now_ms()).max(0) + 59_999) / 60_000;
    format!(
        "this account is locked after too many failed sign-ins: try again in {mins} minute{}, or ask an administrator to unlock it",
        if mins == 1 { "" } else { "s" }
    )
}

fn is_loopback(src: &str) -> bool {
    src.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

impl Security {
    /// Lock an account for `lock` after `failures` failed attempts within
    /// `window`; `failures = 0` turns the lockout off. Applies at once.
    pub fn set_lockout_policy(&self, failures: u64, window: Duration, lock: Duration) {
        self.lockout.failures.store(failures, Relaxed);
        self.lockout.window_secs.store(window.as_secs().max(1), Relaxed);
        self.lockout.lock_secs.store(lock.as_secs().max(1), Relaxed);
    }

    /// `(failures, window, lock)`.
    pub fn lockout_policy(&self) -> (u64, Duration, Duration) {
        (
            self.lockout.failures.load(Relaxed),
            Duration::from_secs(self.lockout.window_secs.load(Relaxed)),
            Duration::from_secs(self.lockout.lock_secs.load(Relaxed)),
        )
    }

    fn lockout_on(&self) -> bool {
        self.lockout.failures.load(Relaxed) > 0
    }

    fn is_account(&self, user: &str) -> bool {
        if user == ADMIN_USER {
            return self.admin_set();
        }
        self.read().users.contains_key(user)
    }

    /// When `user` is locked until, for a sign-in from `source`. The
    /// built-in admin is never locked out of the server itself (a loopback
    /// address), so there is always a way back in.
    pub fn locked_until(&self, user: &str, source: &str) -> Option<i64> {
        if !self.lockout_on() || (user == ADMIN_USER && is_loopback(source)) {
            return None;
        }
        let now = now_ms();
        if self.is_account(user) {
            self.read().locks.get(user).filter(|l| l.locked(now)).map(|l| l.locked_until)
        } else {
            lock(&self.lockout.unknown).get(user).filter(|l| l.locked(now)).map(|l| l.locked_until)
        }
    }

    /// Count a try for the built-in admin from the server itself. It is
    /// never locked there, but after too many tries they are checked only
    /// one at a time, [`LOCAL_ADMIN_EVERY`] apart.
    fn local_admin_try(&self) -> Result<(), AuthError> {
        let max = self.lockout.failures.load(Relaxed);
        let mut t = lock(&self.lockout.local_admin);
        if let (n, Some(last)) = *t
            && n >= max
            && last.elapsed() < LOCAL_ADMIN_EVERY
        {
            let wait = (LOCAL_ADMIN_EVERY - last.elapsed()).as_secs() + 1;
            return Err(AuthError::Unauthenticated(format!(
                "too many wrong passwords: try again in {wait} seconds, or run 'kairox unlock admin' on the server"
            )));
        }
        *t = (t.0 + 1, Some(Instant::now()));
        Ok(())
    }

    /// The account's record as stored now (another node may have counted
    /// failures or locked it); the cached one when the store cannot be read.
    async fn fresh_lockout(&self, user: &str) -> Option<Lockout> {
        match self.store.get(&format!("{KEY_LOCKOUT}{user}")).await {
            Ok(v) => {
                let l = v.and_then(|v| serde_json::from_str::<Lockout>(&v).ok());
                let mut c = self.write();
                match &l {
                    Some(l) => c.locks.insert(user.to_string(), l.clone()),
                    None => c.locks.remove(user),
                };
                l
            }
            Err(e) => {
                tracing::warn!(error = %e, "lockout: security store not readable; using the cached record");
                self.read().locks.get(user).cloned()
            }
        }
    }

    /// Check `user`'s password, minding the lockout: a locked account is
    /// refused without checking; a wrong password is counted (and may lock
    /// the account); a right one clears the count.
    pub(crate) async fn verify_user(&self, user: &str, password: &str, source: &str) -> Result<(), AuthError> {
        let account = self.is_account(user);
        let local_admin = self.lockout_on() && user == ADMIN_USER && is_loopback(source);
        if self.lockout_on() && account && self.fresh_lockout(user).await.is_none() && local_admin {
            // No failures on record: never any, or unlocked since.
            *lock(&self.lockout.local_admin) = (0, None);
        }
        if let Some(until) = self.locked_until(user, source) {
            return Err(AuthError::Unauthenticated(locked_text(until)));
        }
        if local_admin {
            self.local_admin_try()?;
        }
        if !self.verify_hash(self.hash_of(user), password).await {
            if let Some(until) = self.note_failure(user, account, source).await {
                return Err(AuthError::Unauthenticated(locked_text(until)));
            }
            return Err(AuthError::Unauthenticated("invalid user name or password".into()));
        }
        if local_admin {
            *lock(&self.lockout.local_admin) = (0, None);
        }
        if account && self.read().locks.contains_key(user) {
            self.clear_lockout(user).await;
        }
        Ok(())
    }

    /// Count a failed attempt; returns the end of the lock if this one
    /// locks the account.
    async fn note_failure(&self, user: &str, account: bool, source: &str) -> Option<i64> {
        let (max, window, lock_for) = self.lockout_policy();
        if max == 0 {
            return None;
        }
        let now = now_ms();
        let update = |l: &mut Lockout| {
            l.user = user.to_string();
            let from = now - window.as_millis() as i64;
            l.failures.retain(|t| *t > from);
            l.failures.push(now);
            if l.failures.len() as u64 >= max && !l.locked(now) {
                l.locked_until = now + lock_for.as_millis() as i64;
                l.locked_at = now;
                l.source = source.to_string();
                l.failures.clear();
                return Some(l.locked_until);
            }
            None
        };
        let (locked, count) = if account {
            let mut l = self.read().locks.get(user).cloned().unwrap_or_default();
            let locked = update(&mut l);
            let count = l.failures.len();
            match serde_json::to_string(&l) {
                Ok(v) => {
                    if let Err(e) = self.store.put(&format!("{KEY_LOCKOUT}{user}"), &v).await {
                        tracing::error!(error = %e, user, "lockout: failed attempt not stored; counted on this node only");
                    }
                }
                Err(e) => tracing::error!(error = %e, "lockout record"),
            }
            self.write().locks.insert(user.to_string(), l);
            (locked, count)
        } else {
            let mut m = lock(&self.lockout.unknown);
            if m.len() >= MAX_UNKNOWN {
                let from = now - window.as_millis() as i64;
                m.retain(|_, l| l.locked(now) || l.failures.iter().any(|t| *t > from));
            }
            if m.len() >= MAX_UNKNOWN && !m.contains_key(user) {
                return None;
            }
            let l = m.entry(user.to_string()).or_default();
            (update(l), l.failures.len())
        };
        if let Some(until) = locked {
            tracing::warn!(user, source, "account locked after {max} failed sign-ins");
            self.audit(AuditEvent {
                id: String::new(),
                time: now,
                actor: "system".into(),
                action: "account.lock".into(),
                target: user.chars().take(64).collect(),
                outcome: Outcome::Ok,
                detail: format!(
                    "{max} failed sign-ins or signatures within {} minutes, the last from {}; locked until {}{}",
                    window.as_secs() / 60,
                    if source.is_empty() { "an unknown address" } else { source },
                    crate::security::date_text(until),
                    if account { "" } else { " (no such account)" },
                ),
                source: source.to_string(),
                signature: None,
            })
            .await;
        } else {
            tracing::debug!(user, count, "failed sign-in counted");
        }
        locked
    }

    async fn clear_lockout(&self, user: &str) {
        if let Err(e) = self.store.delete(&format!("{KEY_LOCKOUT}{user}")).await {
            tracing::warn!(error = %e, user, "lockout: record not cleared");
        }
        self.write().locks.remove(user);
    }

    /// Unlock an account (and forget its failed attempts). `Ok(false)` if
    /// it was not locked.
    pub async fn unlock(&self, user: &str) -> kairox_core::Result<bool> {
        let now = now_ms();
        let in_store = match self.store.get(&format!("{KEY_LOCKOUT}{user}")).await? {
            Some(v) => serde_json::from_str::<Lockout>(&v).is_ok_and(|l| l.locked(now)),
            None => false,
        };
        let cached = self.read().locks.get(user).is_some_and(|l| l.locked(now));
        let unknown = lock(&self.lockout.unknown).remove(user).is_some_and(|l| l.locked(now));
        self.store.delete(&format!("{KEY_LOCKOUT}{user}")).await?;
        self.write().locks.remove(user);
        Ok(in_store || cached || unknown)
    }

    /// Accounts locked now (existing accounts only), soonest unlock first.
    pub fn lockouts(&self) -> Vec<Lockout> {
        let now = now_ms();
        let c = self.read();
        let mut v: Vec<Lockout> = c
            .locks
            .values()
            .filter(|l| l.locked(now) && (c.users.contains_key(&l.user) || l.user == ADMIN_USER))
            .cloned()
            .collect();
        v.sort_by_key(|l| l.locked_until);
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{MemorySecretStore, SecretStore};
    use crate::{AccessMode, NewUser};
    use std::sync::Arc;

    const PW: &str = "correct horse battery";

    async fn with_user(store: Arc<dyn SecretStore>) -> Security {
        let s = Security::open(AccessMode::Authenticated, store).await;
        if s.get_user("ann").is_none() {
            s.create_user(NewUser {
                name: "ann".into(),
                full_name: String::new(),
                password: PW.into(),
                admin: false,
                groups: vec![],
            })
            .await
            .unwrap();
        }
        s.set_lockout_policy(3, Duration::from_secs(600), Duration::from_secs(600));
        s
    }

    #[tokio::test]
    async fn locks_after_failures_and_unlocks() {
        let store: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
        let s = with_user(store.clone()).await;
        assert!(s.login_from("ann", "wrong 1", "10.0.0.9").await.is_err());
        assert!(s.login_from("ann", PW, "10.0.0.9").await.is_ok(), "a right password clears the count");
        for i in 0..2 {
            let e = s.login_from("ann", &format!("wrong {i}"), "10.0.0.9").await.unwrap_err();
            assert_eq!(e, AuthError::Unauthenticated("invalid user name or password".into()));
        }
        let e = s.login_from("ann", "wrong 3", "10.0.0.9").await.unwrap_err();
        assert!(matches!(&e, AuthError::Unauthenticated(m) if m.contains("locked")), "{e:?}");
        // Locked: even the right password is refused, by every node sharing the store.
        let e = s.login_from("ann", PW, "10.0.0.9").await.unwrap_err();
        assert!(matches!(&e, AuthError::Unauthenticated(m) if m.contains("locked")), "{e:?}");
        let other = with_user(store.clone()).await;
        assert!(other.login_from("ann", PW, "10.0.0.8").await.is_err(), "the lock is cluster-wide");
        assert!(!s.check_password("ann", PW).await, "signatures are refused too");
        let basic = format!("Basic {}", base64_of("ann", PW));
        assert!(s.authenticate_from(Some(&basic), None, "10.0.0.9").await.is_err(), "and Basic");
        let locks = s.lockouts();
        assert_eq!(locks.len(), 1);
        assert_eq!((locks[0].user.as_str(), locks[0].source.as_str()), ("ann", "10.0.0.9"));
        assert!(s.unlock("ann").await.unwrap());
        assert!(!s.unlock("ann").await.unwrap(), "already unlocked");
        assert!(other.login_from("ann", PW, "10.0.0.8").await.is_ok(), "unlocked everywhere");
        // Off: no locks.
        s.set_lockout_policy(0, Duration::from_secs(60), Duration::from_secs(60));
        for _ in 0..4 {
            let _ = s.login_from("ann", "wrong", "x").await;
        }
        assert!(s.login_from("ann", PW, "x").await.is_ok());
    }

    #[tokio::test]
    async fn unknown_names_and_the_builtin_admin() {
        let s = with_user(Arc::new(MemorySecretStore::default())).await;
        s.setup(&s.setup_token().unwrap(), "admin password 12").await.unwrap();
        // A name that is no account locks the same way (nothing is stored).
        for _ in 0..3 {
            let _ = s.login_from("nobody", "x", "10.1.1.1").await;
        }
        let e = s.login_from("nobody", "x", "10.1.1.1").await.unwrap_err();
        assert!(matches!(&e, AuthError::Unauthenticated(m) if m.contains("locked")));
        assert!(s.lockouts().is_empty(), "only accounts are listed");
        assert!(s.store.list().await.unwrap().iter().all(|(k, _)| !k.contains("nobody")));
        // The built-in admin is locked from the network, never from the server itself.
        for _ in 0..3 {
            let _ = s.login_from(ADMIN_USER, "wrong", "192.0.2.10").await;
        }
        assert!(s.login_from(ADMIN_USER, "admin password 12", "192.0.2.10").await.is_err());
        assert!(s.login_from(ADMIN_USER, "admin password 12", "127.0.0.1").await.is_ok(), "loopback recovers");
        assert!(s.lockouts().is_empty(), "and the sign-in cleared the lock");
        assert!(s.login_from(ADMIN_USER, "admin password 12", "192.0.2.10").await.is_ok());
        // On the server itself wrong passwords slow the next tries down.
        for _ in 0..3 {
            let _ = s.login_from(ADMIN_USER, "wrong", "127.0.0.1").await;
        }
        let e = s.login_from(ADMIN_USER, "admin password 12", "127.0.0.1").await.unwrap_err();
        assert!(matches!(&e, AuthError::Unauthenticated(m) if m.contains("too many wrong passwords")), "{e:?}");
        // The wait ends by itself, and `kairox unlock admin` ends it at once.
        lock(&s.lockout.local_admin).1 = Instant::now().checked_sub(LOCAL_ADMIN_EVERY);
        assert!(s.login_from(ADMIN_USER, "wrong", "::1").await.is_err());
        assert!(s.login_from(ADMIN_USER, "admin password 12", "::1").await.is_err(), "one try at a time");
        s.unlock(ADMIN_USER).await.unwrap();
        assert!(s.login_from(ADMIN_USER, "admin password 12", "127.0.0.1").await.is_ok());
        // Through a proxy on the server it is an ordinary remote sign-in.
        for _ in 0..3 {
            let _ = s.login_from(ADMIN_USER, "wrong", "127.0.0.1 (proxy)").await;
        }
        assert!(s.login_from(ADMIN_USER, "admin password 12", "127.0.0.1 (proxy)").await.is_err());
        assert!(s.login_from(ADMIN_USER, "admin password 12", "127.0.0.1").await.is_ok(), "recovery still works");
    }

    fn base64_of(u: &str, p: &str) -> String {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(format!("{u}:{p}"))
    }
}
