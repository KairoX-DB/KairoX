//! Connectors asking for access: a connector names itself and the metric
//! prefix it writes under, an administrator accepts, and the connector
//! collects an API key limited to that prefix.
//!
//! Requests live in the security store, so that every node of a cluster
//! shows and answers them. They hold no secret: the connector proves that a
//! request is its own with a token of which only the hash is kept, and the
//! key is made when the connector collects it.

use crate::acl::{KeyRule, Permission};
use crate::security::{ApiKey, Security, hex, random_id, random_token, sha};
use kairox_core::{Error, Result};
use serde::{Deserialize, Serialize};
use std::time::Duration;

const KEY: &str = "connector-request/";
/// How long a request waits for an answer, and an accepted one for the
/// connector to collect its key.
pub const TTL: Duration = Duration::from_secs(15 * 60);
/// Most requests at a time, in all and from one address. Anyone may ask.
const MAX: usize = 20;
const MAX_PER_SOURCE: usize = 3;
/// Most requests this node takes within [`TTL`]: each is kept in the audit log.
const MAX_ASKED: usize = 60;
/// Letters of a code: no 0/O or 1/I to mix up.
const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RequestState {
    Waiting,
    Accepted,
    Declined,
}

/// What a connector says about itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asking {
    pub name: String,
    /// What it reads, such as `OPC UA`.
    pub kind: String,
    pub version: String,
    /// It writes metrics that start with this and a dot.
    pub prefix: String,
    /// It also writes events and alarms, to streams under the prefix.
    #[serde(default)]
    pub events: bool,
}

impl Asking {
    /// What its key may write: metrics, and streams of events and alarms.
    pub fn patterns(&self) -> Vec<String> {
        let mut p = vec![format!("{}.*", self.prefix)];
        if self.events {
            p.push(format!("event:{}.*", self.prefix));
        }
        p
    }

    /// Trim, and refuse what an administrator could misread.
    pub fn checked(mut self) -> std::result::Result<Asking, String> {
        for (what, v, max) in
            [("name", &mut self.name, 64), ("kind", &mut self.kind, 32), ("version", &mut self.version, 32)]
        {
            *v = v.trim().to_string();
            let plain = |c: char| c.is_ascii_alphanumeric() || " ._-".contains(c);
            if v.is_empty() || v.len() > max || !v.chars().all(plain) {
                return Err(format!("{what} must be 1 to {max} letters, digits, spaces, dots, dashes or underscores"));
            }
        }
        let p = &self.prefix;
        let part = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "_-".contains(c));
        if p.len() > 190 || !p.split('.').all(part) {
            return Err("prefix must be letters, digits, dashes and underscores, with single dots between parts".into());
        }
        if p.split('.').next().is_some_and(|f| f.eq_ignore_ascii_case("kairox")) {
            return Err("metrics starting with kairox are KairoX's own: choose another prefix".into());
        }
        Ok(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorRequest {
    pub id: String,
    #[serde(flatten)]
    pub from: Asking,
    /// Shown by the connector too, so that the administrator can tell that
    /// this request is the one in front of them.
    pub code: String,
    /// Network address it came from.
    pub source: String,
    /// Milliseconds since the epoch.
    pub created: i64,
    pub expires: i64,
    pub state: RequestState,
}

#[derive(Serialize, Deserialize)]
struct Record {
    #[serde(flatten)]
    request: ConnectorRequest,
    token_sha256: String,
    /// Who accepted it.
    by: Option<String>,
    /// The key made for it.
    key_id: Option<String>,
}

/// What the connector gets when it asks how its request stands.
pub enum Collected {
    Waiting,
    Declined,
    /// Expired, or never made: the same answer for a wrong token.
    Unknown,
    /// The key, its secret and who accepted the request.
    Key(ApiKey, String, String),
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

fn new_code() -> String {
    let b = sha(random_token(16).as_bytes());
    let c: String = b[..6].iter().map(|x| ALPHABET[*x as usize % ALPHABET.len()] as char).collect();
    format!("{}-{}", &c[..3], &c[3..])
}

impl Security {
    async fn save_request(&self, r: &Record) -> Result<()> {
        let text = serde_json::to_string(r).map_err(|e| Error::Storage(e.to_string()))?;
        self.store.put(&format!("{KEY}{}", r.request.id), &text).await
    }

    /// Requests that have not expired, oldest first. Expired ones are deleted.
    async fn requests(&self) -> Result<Vec<Record>> {
        let now = now_ms();
        let mut out: Vec<Record> = Vec::new();
        for (k, v) in self.store.list().await?.into_iter().filter(|(k, _)| k.starts_with(KEY)) {
            match serde_json::from_str::<Record>(&v) {
                Ok(r) if r.request.expires > now => out.push(r),
                _ => self.store.delete(&k).await?,
            }
        }
        out.sort_by(|a, b| (a.request.created, &a.request.id).cmp(&(b.request.created, &b.request.id)));
        Ok(out)
    }

    /// Record a request. Returns it with the token that collects the key;
    /// `Ok(Err(..))` when too many are waiting.
    pub async fn ask_access(
        &self,
        from: Asking,
        source: &str,
    ) -> Result<std::result::Result<(ConnectorRequest, String), String>> {
        // One at a time, so that the limits hold.
        let mut asked = self.asking.lock().await;
        let now = now_ms();
        asked.retain(|t| t + TTL.as_millis() as i64 > now);
        let busy = "too many connectors are asking for access: try again in 15 minutes";
        if asked.len() >= MAX_ASKED {
            return Ok(Err(busy.into()));
        }
        asked.push(now);
        let mut all = self.requests().await?;
        // Asking again replaces the request that nobody answered yet.
        let same = |r: &Record| {
            r.request.state == RequestState::Waiting && r.request.source == source && r.request.from.name == from.name
        };
        for r in all.iter().filter(|r| same(r)) {
            self.store.delete(&format!("{KEY}{}", r.request.id)).await?;
        }
        all.retain(|r| !same(r));
        if all.len() >= MAX || all.iter().filter(|r| r.request.source == source).count() >= MAX_PER_SOURCE {
            return Ok(Err(busy.into()));
        }
        let token = random_token(32);
        let request = ConnectorRequest {
            id: random_id(),
            from,
            code: new_code(),
            source: source.into(),
            created: now,
            expires: now + TTL.as_millis() as i64,
            state: RequestState::Waiting,
        };
        let r = Record { request: request.clone(), token_sha256: hex(&sha(token.as_bytes())), by: None, key_id: None };
        self.save_request(&r).await?;
        Ok(Ok((request, token)))
    }

    /// Requests waiting for an administrator.
    pub async fn access_requests(&self) -> Result<Vec<ConnectorRequest>> {
        Ok(self.requests().await?.into_iter().map(|r| r.request).filter(|r| r.state == RequestState::Waiting).collect())
    }

    /// Accept or decline a waiting request; `None` if there is no such one.
    pub async fn answer_access(&self, id: &str, accept: bool, by: &str) -> Result<Option<ConnectorRequest>> {
        let Some(mut r) =
            self.requests().await?.into_iter().find(|r| r.request.id == id && r.request.state == RequestState::Waiting)
        else {
            return Ok(None);
        };
        r.request.state = if accept { RequestState::Accepted } else { RequestState::Declined };
        r.request.expires = now_ms() + TTL.as_millis() as i64;
        r.by = Some(by.into());
        self.save_request(&r).await?;
        Ok(Some(r.request))
    }

    /// The connector asks how its request stands, and gets its key once an
    /// administrator accepted. Asking again (the answer was lost on the way)
    /// replaces the key.
    pub async fn collect_access(&self, id: &str, token: &str) -> Result<Collected> {
        let _one = self.asking.lock().await;
        let Some(text) = self.store.get(&format!("{KEY}{id}")).await? else { return Ok(Collected::Unknown) };
        let Ok(mut r) = serde_json::from_str::<Record>(&text) else { return Ok(Collected::Unknown) };
        // Hashes are compared, so the time it takes tells nothing of the token.
        if r.token_sha256 != hex(&sha(token.as_bytes())) || r.request.expires <= now_ms() {
            return Ok(Collected::Unknown);
        }
        match r.request.state {
            RequestState::Waiting => return Ok(Collected::Waiting),
            RequestState::Declined => return Ok(Collected::Declined),
            RequestState::Accepted => {}
        }
        if let Some(old) = &r.key_id {
            self.revoke_key(old).await?;
        }
        let a = &r.request.from;
        let rules = a.patterns().into_iter().map(|p| KeyRule::new(p, Permission::Write)).collect();
        let expires = match self.key_max_days() {
            0 => None,
            days => Some(now_ms() + days as i64 * 86_400_000),
        };
        let (key, secret) =
            self.create_key_expiring(&format!("{} connector {}", a.kind, a.name), rules, expires).await?;
        r.key_id = Some(key.id.clone());
        self.save_request(&r).await?;
        Ok(Collected::Key(key, secret, r.by.unwrap_or_default()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AccessMode, MemorySecretStore, Principal};
    use std::sync::Arc;

    fn asking(name: &str) -> Asking {
        Asking {
            name: name.into(),
            kind: "OPC UA".into(),
            version: "0.1.0".into(),
            prefix: "acme.kolkata".into(),
            events: false,
        }
    }

    #[test]
    fn names_and_prefixes_are_plain() {
        assert!(asking(" plant 1 ").checked().is_ok_and(|a| a.name == "plant 1"));
        for name in ["", "a\nb", "p\u{0430}y", "<b>"] {
            assert!(asking(name).checked().is_err(), "{name:?}");
        }
        for prefix in ["", "*", "a.*", ".a", "a.", "a..b", "a b", "kairox", "KairoX.monitor"] {
            let a = Asking { prefix: prefix.into(), ..asking("x") };
            assert!(a.checked().is_err(), "{prefix:?}");
        }
    }

    #[tokio::test]
    async fn accepted_connector_gets_a_key_for_its_prefix_only() {
        let store = Arc::new(MemorySecretStore::default());
        // Two nodes on one store.
        let a = Security::open(AccessMode::Authenticated, store.clone()).await;
        let b = Security::open(AccessMode::Authenticated, store).await;
        let (r, token) = a.ask_access(asking("p1"), "10.0.0.5").await.unwrap().unwrap();
        assert!(matches!(a.collect_access(&r.id, &token).await.unwrap(), Collected::Waiting));
        assert!(matches!(a.collect_access(&r.id, "guess").await.unwrap(), Collected::Unknown));
        assert_eq!(b.access_requests().await.unwrap(), vec![r.clone()]);
        assert!(b.answer_access(&r.id, true, "admin").await.unwrap().is_some());
        assert!(b.answer_access(&r.id, false, "admin").await.unwrap().is_none(), "answered once");
        assert!(b.access_requests().await.unwrap().is_empty());
        assert!(matches!(a.collect_access(&r.id, "guess").await.unwrap(), Collected::Unknown));
        let Collected::Key(first, _, by) = a.collect_access(&r.id, &token).await.unwrap() else { panic!("no key") };
        assert_eq!(by, "admin");
        let Collected::Key(key, secret, _) = a.collect_access(&r.id, &token).await.unwrap() else { panic!("no key") };
        assert_eq!(a.list_keys().iter().map(|k| &k.id).collect::<Vec<_>>(), vec![&key.id], "{} was replaced", first.id);
        let p = a.authenticate_from(Some(&format!("Bearer {secret}")), None, "").await.unwrap();
        assert!(matches!(p, Principal::ApiKey { .. }));
        assert!(a.check_metrics(&p, ["acme.kolkata.dcs1.T"], Permission::Write).is_ok());
        assert!(a.check_metrics(&p, ["acme.kolkata.dcs1.T"], Permission::Read).is_err());
        assert!(a.check_metrics(&p, ["acme.kolkata2.T"], Permission::Write).is_err());
    }

    #[tokio::test]
    async fn events_only_when_asked_for() {
        for events in [false, true] {
            let s = Security::in_memory(AccessMode::Authenticated);
            let (r, token) = s.ask_access(Asking { events, ..asking("p1") }, "10.0.0.5").await.unwrap().unwrap();
            s.answer_access(&r.id, true, "admin").await.unwrap().unwrap();
            let Collected::Key(_, secret, _) = s.collect_access(&r.id, &token).await.unwrap() else { panic!("no key") };
            let p = s.authenticate_from(Some(&format!("Bearer {secret}")), None, "").await.unwrap();
            let may = |name| s.check_metrics(&p, [name], Permission::Write).is_ok();
            assert!(may("acme.kolkata.T"));
            assert_eq!(may("event:acme.kolkata.dcs1"), events);
            assert!(!may("event:acme.delhi") && !may("event:acme.kolkata"));
        }
    }

    #[tokio::test]
    async fn declined_and_limited() {
        let s = Security::in_memory(AccessMode::Authenticated);
        let (r, token) = s.ask_access(asking("p1"), "10.0.0.5").await.unwrap().unwrap();
        // Asking again replaces the first request.
        let (r2, token2) = s.ask_access(asking("p1"), "10.0.0.5").await.unwrap().unwrap();
        assert!(matches!(s.collect_access(&r.id, &token).await.unwrap(), Collected::Unknown));
        s.answer_access(&r2.id, false, "admin").await.unwrap().unwrap();
        assert!(matches!(s.collect_access(&r2.id, &token2).await.unwrap(), Collected::Declined));
        assert!(s.list_keys().is_empty());
        for n in ["p2", "p3"] {
            s.ask_access(asking(n), "10.0.0.5").await.unwrap().unwrap();
        }
        assert!(s.ask_access(asking("p4"), "10.0.0.5").await.unwrap().is_err(), "one address, three requests");
        assert!(s.ask_access(asking("p4"), "10.0.0.6").await.unwrap().is_ok());
    }
}
