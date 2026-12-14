//! Managing users, groups and ACL rules (admin only; the API checks that).
//!
//! Records: `user/<name>` (with the Argon2id hash), `group/<name>`,
//! `acl/<id>`. A user lists its groups; deleting a group removes it from
//! its members and deletes its rules, deleting a user deletes its rules.

use crate::Permission;
use crate::acl::{AclRule, Subject, TagConditions, check_pattern, check_tags};
use crate::security::{
    ADMIN_USER, Group, KEY_ACL, KEY_GROUP, KEY_USER, Security, User, UserRecord, hex, now_ms, random_token, sha,
};
use kairox_core::Error;
use serde::{Deserialize, Serialize};

#[derive(Debug)]
pub enum ManageError {
    /// Bad input or a name already taken: HTTP 400.
    Invalid(String),
    /// HTTP 404.
    NotFound(String),
    Storage(Error),
}

impl std::fmt::Display for ManageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ManageError::Invalid(m) | ManageError::NotFound(m) => f.write_str(m),
            ManageError::Storage(e) => write!(f, "{e}"),
        }
    }
}

impl From<Error> for ManageError {
    fn from(e: Error) -> Self {
        ManageError::Storage(e)
    }
}

type R<T> = std::result::Result<T, ManageError>;

#[derive(Debug, Clone, Deserialize)]
pub struct NewUser {
    pub name: String,
    /// The person's full name (for electronic signatures).
    #[serde(default)]
    pub full_name: String,
    pub password: String,
    #[serde(default)]
    pub admin: bool,
    #[serde(default)]
    pub groups: Vec<String>,
}

/// Fields left out stay as they are.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UserUpdate {
    pub full_name: Option<String>,
    pub password: Option<String>,
    pub admin: Option<bool>,
    pub groups: Option<Vec<String>>,
    pub disabled: Option<bool>,
}

/// A group as listed, with its members.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct GroupInfo {
    #[serde(flatten)]
    pub group: Group,
    pub members: Vec<String>,
}

/// Names of users and groups: 1 to 64 of `a-z 0-9 . _ -`, starting with a
/// letter or digit.
fn check_name(what: &str, n: &str) -> R<()> {
    let ok = !n.is_empty()
        && n.len() <= 64
        && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
        && n.chars().next().is_some_and(|c| c.is_ascii_alphanumeric());
    if ok {
        Ok(())
    } else {
        Err(ManageError::Invalid(format!(
            "{what} name '{n}' must be 1 to 64 lowercase letters, digits, '.', '_' or '-', starting with a letter or digit"
        )))
    }
}

/// Up to 200 characters, no control characters.
fn check_full_name(n: &str) -> R<String> {
    let n = n.trim();
    if n.chars().count() > 200 || n.chars().any(char::is_control) {
        return Err(ManageError::Invalid(
            "full name must be at most 200 characters, without control characters".into(),
        ));
    }
    Ok(n.to_string())
}

fn json<T: Serialize>(v: &T) -> R<String> {
    serde_json::to_string(v).map_err(|e| ManageError::Storage(Error::Storage(e.to_string())))
}

impl Security {
    fn check_groups(&self, groups: &[String]) -> R<Vec<String>> {
        let c = self.read();
        let mut out: Vec<String> = Vec::new();
        for g in groups {
            let g = g.trim();
            if !c.groups.contains_key(g) {
                return Err(ManageError::Invalid(format!("no such group: {g}")));
            }
            if !out.iter().any(|x| x == g) {
                out.push(g.to_string());
            }
        }
        out.sort();
        Ok(out)
    }

    async fn put_user(&self, rec: UserRecord) -> R<User> {
        self.store.put(&format!("{KEY_USER}{}", rec.user.name), &json(&rec)?).await?;
        let user = rec.user.clone();
        self.write().users.insert(user.name.clone(), rec);
        Ok(user)
    }

    pub(crate) async fn set_user_password(&self, name: &str, password: &str) -> R<()> {
        let mut rec = self.read().users.get(name).cloned().ok_or_else(|| no_user(name))?;
        rec.hash = self.hash_password(password).await?;
        self.put_user(rec).await?;
        Ok(())
    }

    pub fn list_users(&self) -> Vec<User> {
        self.read().users.values().map(|u| u.user.clone()).collect()
    }

    pub fn get_user(&self, name: &str) -> Option<User> {
        self.read().users.get(name).map(|u| u.user.clone())
    }

    pub async fn create_user(&self, n: NewUser) -> R<User> {
        let name = n.name.trim().to_string();
        check_name("user", &name)?;
        if name == ADMIN_USER {
            return Err(ManageError::Invalid("'admin' is the built-in account".into()));
        }
        if self.read().users.contains_key(&name) {
            return Err(ManageError::Invalid(format!("user '{name}' already exists")));
        }
        self.check_new_password(&n.password).map_err(ManageError::Invalid)?;
        let full_name = check_full_name(&n.full_name)?;
        let groups = self.check_groups(&n.groups)?;
        let hash = self.hash_password(&n.password).await?;
        let user = User { name, admin: n.admin, groups, disabled: false, full_name, created: now_ms() };
        self.put_user(UserRecord { user, hash }).await
    }

    pub async fn update_user(&self, name: &str, u: UserUpdate) -> R<User> {
        let mut rec = self.read().users.get(name).cloned().ok_or_else(|| no_user(name))?;
        let mut end_sessions = false;
        if let Some(p) = &u.password {
            self.check_new_password(p).map_err(ManageError::Invalid)?;
            rec.hash = self.hash_password(p).await?;
            end_sessions = true;
        }
        if let Some(f) = &u.full_name {
            rec.user.full_name = check_full_name(f)?;
        }
        if let Some(g) = &u.groups {
            rec.user.groups = self.check_groups(g)?;
        }
        if let Some(a) = u.admin {
            rec.user.admin = a;
        }
        if let Some(d) = u.disabled {
            end_sessions |= d;
            rec.user.disabled = d;
        }
        let user = self.put_user(rec).await?;
        if end_sessions {
            self.end_logins(name);
        }
        Ok(user)
    }

    pub async fn delete_user(&self, name: &str) -> R<()> {
        if !self.read().users.contains_key(name) {
            return Err(no_user(name));
        }
        self.delete_rules_of(&Subject::User(name.to_string())).await?;
        self.delete_cert_mappings_of(&crate::cert::CertTarget::User(name.to_string())).await?;
        self.clear_limits(&crate::limits::LimitTarget::User(name.to_string())).await?;
        self.store.delete(&format!("{KEY_USER}{name}")).await?;
        self.write().users.remove(name);
        self.end_logins(name);
        Ok(())
    }

    pub fn list_groups(&self) -> Vec<GroupInfo> {
        let c = self.read();
        c.groups
            .values()
            .map(|g| GroupInfo {
                group: g.clone(),
                members: c
                    .users
                    .values()
                    .filter(|u| u.user.groups.contains(&g.name))
                    .map(|u| u.user.name.clone())
                    .collect(),
            })
            .collect()
    }

    pub async fn create_group(&self, name: &str, description: &str) -> R<Group> {
        let name = name.trim();
        check_name("group", name)?;
        if self.read().groups.contains_key(name) {
            return Err(ManageError::Invalid(format!("group '{name}' already exists")));
        }
        let g = Group { name: name.to_string(), description: description.trim().to_string(), created: now_ms() };
        self.store.put(&format!("{KEY_GROUP}{name}"), &json(&g)?).await?;
        self.write().groups.insert(g.name.clone(), g.clone());
        Ok(g)
    }

    pub async fn update_group(&self, name: &str, description: &str) -> R<Group> {
        let mut g = self.read().groups.get(name).cloned().ok_or_else(|| no_group(name))?;
        g.description = description.trim().to_string();
        self.store.put(&format!("{KEY_GROUP}{name}"), &json(&g)?).await?;
        self.write().groups.insert(g.name.clone(), g.clone());
        Ok(g)
    }

    /// Delete a group, its rules, and its membership of every user.
    pub async fn delete_group(&self, name: &str) -> R<()> {
        if !self.read().groups.contains_key(name) {
            return Err(no_group(name));
        }
        self.delete_rules_of(&Subject::Group(name.to_string())).await?;
        self.clear_limits(&crate::limits::LimitTarget::Group(name.to_string())).await?;
        let members: Vec<UserRecord> =
            self.read().users.values().filter(|u| u.user.groups.iter().any(|g| g == name)).cloned().collect();
        for mut m in members {
            m.user.groups.retain(|g| g != name);
            self.put_user(m).await?;
        }
        self.store.delete(&format!("{KEY_GROUP}{name}")).await?;
        self.write().groups.remove(name);
        Ok(())
    }

    pub fn list_rules(&self) -> Vec<AclRule> {
        self.read().rules.clone()
    }

    pub async fn create_rule(&self, subject: Subject, pattern: &str, permission: Permission) -> R<AclRule> {
        self.create_rule_with_tags(subject, pattern, permission, TagConditions::new()).await
    }

    /// A rule limited to the series with these tag values (empty: every
    /// series of the matching metrics).
    pub async fn create_rule_with_tags(
        &self,
        subject: Subject,
        pattern: &str,
        permission: Permission,
        tags: TagConditions,
    ) -> R<AclRule> {
        let pattern = pattern.trim();
        check_pattern(pattern).map_err(ManageError::Invalid)?;
        let tags = check_tags(&tags).map_err(ManageError::Invalid)?;
        {
            let c = self.read();
            let exists = match &subject {
                Subject::User(n) => c.users.contains_key(n),
                Subject::Group(n) => c.groups.contains_key(n),
            };
            if !exists {
                return Err(ManageError::Invalid(format!("no such {subject}")));
            }
            if c.rules
                .iter()
                .any(|r| r.subject == subject && r.pattern == pattern && r.permission == permission && r.tags == tags)
            {
                return Err(ManageError::Invalid("the same rule already exists".into()));
            }
        }
        let id = hex(&sha(random_token(16).as_bytes())[..6]);
        let rule = AclRule { id, subject, pattern: pattern.to_string(), permission, tags, created: now_ms() };
        self.store.put(&format!("{KEY_ACL}{}", rule.id), &json(&rule)?).await?;
        self.write().rules.push(rule.clone());
        Ok(rule)
    }

    pub async fn delete_rule(&self, id: &str) -> R<AclRule> {
        let rule = self.read().rules.iter().find(|r| r.id == id).cloned();
        let Some(rule) = rule else {
            return Err(ManageError::NotFound(format!("no such rule: {id}")));
        };
        self.store.delete(&format!("{KEY_ACL}{id}")).await?;
        self.write().rules.retain(|r| r.id != id);
        Ok(rule)
    }

    async fn delete_rules_of(&self, s: &Subject) -> R<()> {
        let ids: Vec<String> = self.read().rules.iter().filter(|r| &r.subject == s).map(|r| r.id.clone()).collect();
        for id in ids {
            self.delete_rule(&id).await?;
        }
        Ok(())
    }
}

fn no_user(n: &str) -> ManageError {
    ManageError::NotFound(format!("no such user: {n}"))
}

fn no_group(n: &str) -> ManageError {
    ManageError::NotFound(format!("no such group: {n}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AccessMode;
    use crate::security::{AuthError, Need, Principal};
    use crate::store::{MemorySecretStore, SecretStore};
    use base64::Engine;
    use std::sync::Arc;

    const PW: &str = "correct horse battery";

    fn basic(u: &str, p: &str) -> String {
        format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{u}:{p}")))
    }

    async fn sec(mode: AccessMode) -> Security {
        Security::open(mode, Arc::new(MemorySecretStore::default())).await
    }

    fn new_user(name: &str, groups: &[&str]) -> NewUser {
        NewUser {
            full_name: String::new(),
            name: name.into(),
            password: PW.into(),
            admin: false,
            groups: groups.iter().map(|g| g.to_string()).collect(),
        }
    }

    #[tokio::test]
    async fn users_sign_in_and_follow_rules() {
        let s = sec(AccessMode::Authenticated).await;
        s.create_group("operators", "Plant operators").await.unwrap();
        assert!(matches!(s.create_user(new_user("Bad Name", &[])).await, Err(ManageError::Invalid(_))));
        assert!(matches!(s.create_user(new_user("admin", &[])).await, Err(ManageError::Invalid(_))));
        assert!(matches!(s.create_user(new_user("bob", &["nope"])).await, Err(ManageError::Invalid(_))));
        s.create_user(new_user("bob", &["operators"])).await.unwrap();
        assert!(s.create_user(new_user("bob", &[])).await.is_err(), "duplicate");

        let bob = s.authenticate(Some(&basic("bob", PW)), None).await.unwrap();
        assert_eq!(bob, Principal::User { name: "bob".into(), admin: false });
        assert!(s.authenticate(Some(&basic("bob", "wrong password!")), None).await.is_err());
        assert!(s.authorize(&bob, Need::Read).is_ok());
        assert!(s.authorize(&bob, Need::Admin).is_err());

        // Deny by default in authenticated mode.
        assert!(matches!(s.check_metrics(&bob, ["plant1.temp"], Permission::Read), Err(AuthError::Forbidden(_))));
        s.create_rule(Subject::Group("operators".into()), "plant1.*", Permission::Read).await.unwrap();
        s.create_rule(Subject::User("bob".into()), "plant1.setpoint", Permission::ReadWrite).await.unwrap();
        assert!(s.check_metrics(&bob, ["plant1.temp", "plant1.speed"], Permission::Read).is_ok());
        assert!(s.check_metrics(&bob, ["plant1.temp"], Permission::Write).is_err());
        assert!(s.check_metrics(&bob, ["plant1.setpoint"], Permission::Write).is_ok());
        assert!(s.check_metrics(&bob, ["plant2.temp"], Permission::Read).is_err());
        let names = vec!["plant1.temp".to_string(), "plant2.temp".to_string()];
        assert_eq!(s.readable(&bob, names), vec!["plant1.temp".to_string()]);
        let e = s.explain(&bob, "plant1.temp", None);
        assert!(e.read && !e.write, "{}", e.reason);
        assert!(e.reason.contains("group operators"), "{}", e.reason);

        // Leaving the group removes the grant; deleting the group too.
        s.update_user("bob", UserUpdate { groups: Some(vec![]), ..Default::default() }).await.unwrap();
        assert!(s.check_metrics(&bob, ["plant1.temp"], Permission::Read).is_err());
        s.update_user("bob", UserUpdate { groups: Some(vec!["operators".into()]), ..Default::default() })
            .await
            .unwrap();
        assert_eq!(s.list_groups()[0].members, vec!["bob".to_string()]);
        s.delete_group("operators").await.unwrap();
        assert!(s.get_user("bob").unwrap().groups.is_empty());
        assert_eq!(s.list_rules().len(), 1, "group rule deleted");

        // Administrators may do everything.
        s.update_user("bob", UserUpdate { admin: Some(true), ..Default::default() }).await.unwrap();
        let bob = s.authenticate(Some(&basic("bob", PW)), None).await.unwrap();
        assert!(bob.is_admin() && s.authorize(&bob, Need::Admin).is_ok());
        assert!(s.check_metrics(&bob, ["anything"], Permission::Write).is_ok());
    }

    #[tokio::test]
    async fn disable_delete_and_password() {
        let s = sec(AccessMode::Authenticated).await;
        s.create_user(new_user("ann", &[])).await.unwrap();
        let session = s.login("ann", PW).await.unwrap();
        assert!(matches!(s.authenticate(None, Some(&session)).await.unwrap(), Principal::User { .. }));

        s.update_user("ann", UserUpdate { disabled: Some(true), ..Default::default() }).await.unwrap();
        assert_eq!(s.authenticate(None, Some(&session)).await.unwrap(), Principal::Anonymous);
        assert!(s.login("ann", PW).await.is_err(), "disabled");
        s.update_user("ann", UserUpdate { disabled: Some(false), ..Default::default() }).await.unwrap();

        let ann = Principal::User { name: "ann".into(), admin: false };
        s.change_password(&ann, PW, "a brand new password").await.unwrap();
        assert!(s.login("ann", PW).await.is_err());
        assert!(s.login("ann", "a brand new password").await.is_ok());
        s.create_rule(Subject::User("ann".into()), "x.*", Permission::Read).await.unwrap();
        s.delete_user("ann").await.unwrap();
        assert!(s.list_rules().is_empty(), "rules of a deleted user go too");
        assert!(s.login("ann", "a brand new password").await.is_err());
        assert!(matches!(s.delete_user("ann").await, Err(ManageError::NotFound(_))));
    }

    #[tokio::test]
    async fn mixed_mode_protects_only_named_metrics() {
        let s = sec(AccessMode::Mixed).await;
        let anon = Principal::Anonymous;
        assert!(s.unrestricted(&anon, Permission::Write), "no rules yet: open");
        s.create_group("finance", "").await.unwrap();
        s.create_user(new_user("eve", &["finance"])).await.unwrap();
        s.create_rule(Subject::Group("finance".into()), "billing.*", Permission::ReadWrite).await.unwrap();
        assert!(!s.unrestricted(&anon, Permission::Write));
        assert!(s.check_metrics(&anon, ["cpu.load"], Permission::Write).is_ok(), "unprotected");
        assert!(matches!(
            s.check_metrics(&anon, ["billing.total"], Permission::Read),
            Err(AuthError::Unauthenticated(_))
        ));
        let eve = Principal::User { name: "eve".into(), admin: false };
        assert!(s.check_metrics(&eve, ["billing.total", "cpu.load"], Permission::Write).is_ok());
    }

    #[tokio::test]
    async fn records_survive_reopen() {
        let store: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
        let s = Security::open(AccessMode::Authenticated, store.clone()).await;
        s.create_group("ops", "Operations").await.unwrap();
        s.create_user(new_user("joe", &["ops"])).await.unwrap();
        let rule = s.create_rule(Subject::Group("ops".into()), "*", Permission::Read).await.unwrap();
        let s2 = Security::open(AccessMode::Authenticated, store).await;
        assert_eq!(s2.list_users().len(), 1);
        assert_eq!(s2.list_groups()[0].group.description, "Operations");
        assert_eq!(s2.list_rules(), vec![rule]);
        let joe = s2.authenticate(Some(&basic("joe", PW)), None).await.unwrap();
        assert!(s2.unrestricted(&joe, Permission::Read), "a '*' rule covers every metric");
        assert!(!s2.unrestricted(&joe, Permission::Write));
    }

    fn tags(kv: &[(&str, &[&str])]) -> TagConditions {
        kv.iter().map(|(k, v)| (k.to_string(), v.iter().map(|x| x.to_string()).collect())).collect()
    }

    fn series(kv: &[(&str, &str)]) -> kairox_core::Tags {
        kv.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[tokio::test]
    async fn rules_with_tag_conditions() {
        use crate::SeriesScope;
        let s = sec(AccessMode::Authenticated).await;
        s.create_group("plant1", "").await.unwrap();
        s.create_user(new_user("op", &["plant1"])).await.unwrap();
        let op = Principal::User { name: "op".into(), admin: false };
        assert!(
            s.create_rule_with_tags(Subject::Group("plant1".into()), "*", Permission::Read, tags(&[("site", &[])]))
                .await
                .is_err(),
            "a tag needs a value"
        );
        s.create_rule_with_tags(
            Subject::Group("plant1".into()),
            "*",
            Permission::ReadWrite,
            tags(&[("site", &["plant1", " plant1b "]), ("area", &["north"])]),
        )
        .await
        .unwrap();
        assert_eq!(s.list_rules()[0].tags["site"], vec!["plant1".to_string(), "plant1b".to_string()], "trimmed");
        assert!(!s.unrestricted(&op, Permission::Read), "a '*' rule with tags is not unrestricted");
        assert!(s.has_tag_conditions(&op));
        // Metric level: some series may be read.
        assert!(s.check_metrics(&op, ["temp"], Permission::Read).is_ok());
        let scope = s.series_scope(&op, "temp", Permission::Read);
        assert!(scope.allows(&series(&[("site", "plant1"), ("area", "north"), ("line", "3")])));
        assert!(!scope.allows(&series(&[("site", "plant1")])), "area is required too");
        assert!(!scope.allows(&series(&[("site", "plant2"), ("area", "north")])));
        // Writes are checked series by series.
        let ok = series(&[("site", "plant1b"), ("area", "north")]);
        let bad = series(&[("site", "plant2"), ("area", "north")]);
        assert!(s.check_series(&op, [("temp", &ok)], Permission::Write).is_ok());
        let e = s.check_series(&op, [("temp", &ok), ("temp", &bad)], Permission::Write).unwrap_err();
        assert!(matches!(&e, AuthError::Forbidden(m) if m.contains("site=plant2")), "{e:?}");
        // A rule without tags for one metric widens it to every series.
        s.create_rule(Subject::User("op".into()), "temp", Permission::Read).await.unwrap();
        assert_eq!(s.series_scope(&op, "temp", Permission::Read), SeriesScope::All);
        assert!(matches!(s.series_scope(&op, "temp", Permission::Write), SeriesScope::Only(_)));
        // The check tool explains a metric and one series.
        let e = s.explain(&op, "speed", None);
        assert!(e.read && e.write && e.read_tags.is_some(), "{e:?}");
        assert!(e.reason.contains("only series with area=north, site=plant1|plant1b"), "{}", e.reason);
        let e = s.explain(&op, "speed", Some(&bad));
        assert!(!e.read && !e.write, "{e:?}");
        let e = s.explain(&op, "speed", Some(&ok));
        assert!(e.read && e.write, "{e:?}");
    }

    #[tokio::test]
    async fn key_rules_with_tag_conditions() {
        let s = sec(AccessMode::Authenticated).await;
        let mut rule = crate::KeyRule::new("plant.*", Permission::Write);
        rule.tags = tags(&[("site", &["plant1"])]);
        let (_, secret) = s.create_key_with_rules("collector", vec![rule]).await.unwrap();
        let p = s.authenticate(Some(&format!("Bearer {secret}")), None).await.unwrap();
        assert!(!s.unrestricted(&p, Permission::Write));
        let p1 = series(&[("site", "plant1")]);
        let p2 = series(&[("site", "plant2")]);
        assert!(s.check_series(&p, [("plant.temp", &p1)], Permission::Write).is_ok());
        assert!(s.check_series(&p, [("plant.temp", &p2)], Permission::Write).is_err());
        assert!(s.check_series(&p, [("other", &p1)], Permission::Write).is_err());
        let e = s.explain(&p, "plant.temp", Some(&p1));
        assert!(e.write && e.reason.contains("(site=plant1)"), "{e:?}");
    }
}
