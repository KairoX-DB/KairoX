//! Electronic signatures (21 CFR Part 11, EU GMP Annex 11; ADR 0021).
//!
//! When the policy asks for it, an action (a correction, a delete, a
//! setting change, a user or access change, a restore) is only carried out
//! if the request carries a signature block: the signer's own password
//! again, the meaning of the signature and a reason. The server checks the
//! password and records a [`Signature`] in the action's audit event: who
//! signed (sign-in name and full name), when, the meaning, the reason, the
//! SHA-256 of the change (method, path and body) and a seal, the SHA-256 of
//! all of these, which shows whether a stored signature was altered.
//!
//! Only people sign: an API key cannot, and neither can an anonymous
//! caller. The audit log has no way to change or delete an event.

use crate::security::{ADMIN_USER, Principal, Security, hex, now_ms, sha};
use crate::{AuthError, audit::AuditEvent};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// What a signature may mean. The UI offers these.
pub const MEANINGS: [&str; 4] = ["Approved", "Reviewed", "Performed", "Verified"];
/// Longest reason, in characters.
pub const MAX_REASON: usize = 500;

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

/// Which actions need a signature. All off by default.
#[derive(Default)]
pub struct Policy {
    on: [AtomicBool; 5],
}

impl Policy {
    pub fn set(&self, a: SignedAction, required: bool) {
        self.on[a as usize].store(required, Relaxed);
    }

    pub fn required(&self, a: SignedAction) -> bool {
        self.on[a as usize].load(Relaxed)
    }

    /// The actions that need a signature now.
    pub fn list(&self) -> Vec<SignedAction> {
        SignedAction::ALL.into_iter().filter(|a| self.required(*a)).collect()
    }
}

/// The signature block a client sends with an action.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SignatureRequest {
    /// The signer's own password, entered again.
    pub password: String,
    /// One of [`MEANINGS`].
    pub meaning: String,
    pub reason: String,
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
    fn seal_of(&self) -> String {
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
        hex(&sha(text.as_bytes()))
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

/// SHA-256 (hex) of a change: method, path with query, and body.
pub fn change_hash(method: &str, path_and_query: &str, body: &[u8]) -> String {
    let mut data = Vec::with_capacity(method.len() + path_and_query.len() + body.len() + 2);
    data.extend_from_slice(method.as_bytes());
    data.push(b'\n');
    data.extend_from_slice(path_and_query.as_bytes());
    data.push(b'\n');
    data.extend_from_slice(body);
    hex(&sha(&data))
}

impl Security {
    /// The actions that need a signature on this node.
    pub fn signature_policy(&self) -> &Policy {
        &self.esign
    }

    /// Check a signature block and make the signature. The password is
    /// checked like a sign-in (Argon2id; a wrong one waits half a second).
    pub async fn sign(
        &self,
        who: &Principal,
        req: &SignatureRequest,
        action: SignedAction,
        change_sha256: String,
    ) -> Result<Signature, AuthError> {
        self.sign_from(who, req, action, change_sha256, "").await
    }

    /// [`Security::sign`] for a client at address `source`: a wrong
    /// password counts towards the account lockout.
    pub async fn sign_from(
        &self,
        who: &Principal,
        req: &SignatureRequest,
        action: SignedAction,
        change_sha256: String,
        source: &str,
    ) -> Result<Signature, AuthError> {
        let user = match who {
            Principal::Admin => ADMIN_USER.to_string(),
            Principal::User { name, .. } => name.clone(),
            Principal::ApiKey { .. } | Principal::Anonymous => {
                return Err(AuthError::Forbidden(
                    "an electronic signature needs a person: sign in with your user name and password".into(),
                ));
            }
        };
        let meaning = MEANINGS
            .iter()
            .find(|m| m.eq_ignore_ascii_case(req.meaning.trim()))
            .ok_or_else(|| AuthError::Forbidden(format!("signature meaning must be one of {}", MEANINGS.join(", "))))?;
        let reason = req.reason.trim();
        if reason.is_empty() || reason.chars().count() > MAX_REASON {
            return Err(AuthError::Forbidden(format!("give a signature reason of 1 to {MAX_REASON} characters")));
        }
        match self.check_password_from(&user, &req.password, source).await {
            Ok(()) => {}
            Err(AuthError::Unauthenticated(m) | AuthError::Forbidden(m)) if m.contains("locked") => {
                return Err(AuthError::Forbidden(m));
            }
            Err(_) => return Err(AuthError::Forbidden("signature password is wrong".into())),
        }
        let mut s = Signature {
            signer: who.label(),
            full_name: self.full_name(&user),
            user,
            time: now_ms(),
            meaning: meaning.to_string(),
            reason: reason.to_string(),
            action,
            change_sha256,
            seal: String::new(),
        };
        s.seal = s.seal_of();
        Ok(s)
    }
}

impl AuditEvent {
    /// The event with a signature attached.
    pub fn signed(mut self, s: Option<Signature>) -> Self {
        self.signature = s;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AccessMode, NewUser};

    #[tokio::test]
    async fn sign_checks_password_meaning_and_reason() {
        let s = Security::in_memory(AccessMode::Authenticated);
        s.setup(&s.setup_token().unwrap(), "admin password 1").await.unwrap();
        s.create_user(NewUser {
            name: "ann".into(),
            full_name: "Ann Example".into(),
            password: "ann's password".into(),
            admin: false,
            groups: vec![],
        })
        .await
        .unwrap();
        let ann = Principal::User { name: "ann".into(), admin: false };
        let req = |pw: &str, meaning: &str, reason: &str| SignatureRequest {
            password: pw.into(),
            meaning: meaning.into(),
            reason: reason.into(),
        };
        let h = change_hash("POST", "/api/v1/datapoints/delete", b"{}");
        let sig = s
            .sign(&ann, &req("ann's password", "approved", " sensor fault "), SignedAction::Deletes, h.clone())
            .await
            .unwrap();
        assert_eq!(sig.meaning, "Approved");
        assert_eq!(sig.reason, "sensor fault");
        assert_eq!(sig.full_name, "Ann Example");
        assert_eq!(sig.signer, "user:ann");
        assert_eq!(sig.change_sha256, h);
        assert!(sig.intact());
        let mut forged = sig.clone();
        forged.reason = "something else".into();
        assert!(!forged.intact());

        let bad = |r: Result<Signature, AuthError>, what: &str| match r {
            Err(AuthError::Forbidden(m)) => assert!(m.contains(what), "{m}"),
            other => panic!("{other:?}"),
        };
        bad(s.sign(&ann, &req("wrong password", "Approved", "x"), SignedAction::Deletes, h.clone()).await, "password");
        bad(s.sign(&ann, &req("ann's password", "Liked", "x"), SignedAction::Deletes, h.clone()).await, "meaning");
        bad(s.sign(&ann, &req("ann's password", "Approved", "  "), SignedAction::Deletes, h.clone()).await, "reason");
        let key = Principal::ApiKey { id: "k".into(), rules: vec![] };
        bad(s.sign(&key, &req("x", "Approved", "x"), SignedAction::Deletes, h.clone()).await, "person");
        let r = req("admin password 1", "Performed", "x");
        let admin = s.sign(&Principal::Admin, &r, SignedAction::Settings, h).await.unwrap();
        assert_eq!(admin.full_name, "Built-in administrator");
    }

    #[test]
    fn policy_and_hash() {
        let p = Policy::default();
        assert!(p.list().is_empty());
        p.set(SignedAction::Restores, true);
        assert_eq!(p.list(), vec![SignedAction::Restores]);
        assert_eq!(SignedAction::parse("accounts"), Some(SignedAction::Accounts));
        assert_ne!(change_hash("POST", "/a", b"1"), change_hash("POST", "/a", b"2"));
    }
}
