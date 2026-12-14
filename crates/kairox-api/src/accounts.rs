//! Users, groups, ACL rules and the audit log (administrators only; the
//! middleware checks that).
//!
//! | Endpoint                       | Notes                                                   |
//! |--------------------------------|---------------------------------------------------------|
//! | `GET    /api/v1/users`         | `{users: [...]}` (never password hashes)                |
//! | `POST   /api/v1/users`         | `{name, password, admin?, groups?}`                     |
//! | `GET    /api/v1/users/{name}`  | one user                                                |
//! | `PUT    /api/v1/users/{name}`  | `{password?, admin?, groups?, disabled?}`               |
//! | `DELETE /api/v1/users/{name}`  | also deletes the user's rules                           |
//! | `GET    /api/v1/groups`        | `{groups: [{name, description, created, members}]}`     |
//! | `POST   /api/v1/groups`        | `{name, description?}`                                  |
//! | `PUT    /api/v1/groups/{name}` | `{description}`                                         |
//! | `DELETE /api/v1/groups/{name}` | also deletes its rules and memberships                  |
//! | `GET    /api/v1/acl`           | `{rules: [...]}`                                        |
//! | `POST   /api/v1/acl`           | `{subject: {kind, name}, pattern, permission}`          |
//! | `DELETE /api/v1/acl/{id}`      |                                                         |
//! | `POST   /api/v1/acl/check`     | `{subject: {kind: user/api_key/anonymous, name}, metric}` -> `{read, write, reason}` |
//! | `GET    /api/v1/audit`         | `?from=&to=&limit=&actor=&action=&outcome=` newest first |

use crate::auth::{AuthState, bad_request, internal, noted, parse};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use kairox_auth::{AuditQuery, ManageError, NewUser, Outcome, Permission, Principal, Subject, UserUpdate};
use serde::Deserialize;
use serde_json::json;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn routes(st: AuthState) -> Router {
    Router::new()
        .route("/api/v1/users", get(list_users).post(create_user))
        .route("/api/v1/users/{name}", get(get_user).put(update_user).delete(delete_user))
        .route("/api/v1/groups", get(list_groups).post(create_group))
        .route("/api/v1/groups/{name}", axum::routing::put(update_group).delete(delete_group))
        .route("/api/v1/acl", get(list_rules).post(create_rule))
        .route("/api/v1/acl/check", post(check))
        .route("/api/v1/acl/{id}", delete(delete_rule))
        .route("/api/v1/audit", get(audit))
        .with_state(st)
}

fn manage_error(e: ManageError) -> Response {
    match e {
        ManageError::Invalid(m) => bad_request(m),
        ManageError::NotFound(m) => (StatusCode::NOT_FOUND, Json(json!({ "errors": [m] }))).into_response(),
        ManageError::Storage(e) => internal(e),
    }
}

async fn list_users(State(st): State<AuthState>) -> Response {
    Json(json!({ "users": st.security.list_users() })).into_response()
}

async fn get_user(State(st): State<AuthState>, Path(name): Path<String>) -> Response {
    match st.security.get_user(&name) {
        Some(u) => Json(u).into_response(),
        None => manage_error(ManageError::NotFound(format!("no such user: {name}"))),
    }
}

async fn create_user(State(st): State<AuthState>, body: Bytes) -> Response {
    let n: NewUser = match parse(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    match st.security.create_user(n).await {
        Ok(u) => {
            let detail = format!("{}groups: {}", if u.admin { "administrator; " } else { "" }, u.groups.join(", "));
            noted((StatusCode::CREATED, Json(&u)).into_response(), Some(u.name.clone()), detail)
        }
        Err(e) => manage_error(e),
    }
}

async fn update_user(State(st): State<AuthState>, Path(name): Path<String>, body: Bytes) -> Response {
    let u: UserUpdate = match parse(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    // What changed, for the audit log (never the password itself).
    let mut what = vec![];
    if u.password.is_some() {
        what.push("password reset".to_string());
    }
    if let Some(a) = u.admin {
        what.push(if a { "made administrator" } else { "administrator removed" }.into());
    }
    if let Some(g) = &u.groups {
        what.push(format!("groups: {}", g.join(", ")));
    }
    if let Some(d) = u.disabled {
        what.push(if d { "disabled" } else { "enabled" }.into());
    }
    match st.security.update_user(&name, u).await {
        Ok(u) => noted(Json(u).into_response(), None, what.join("; ")),
        Err(e) => manage_error(e),
    }
}

async fn delete_user(State(st): State<AuthState>, Path(name): Path<String>) -> Response {
    match st.security.delete_user(&name).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => manage_error(e),
    }
}

async fn list_groups(State(st): State<AuthState>) -> Response {
    Json(json!({ "groups": st.security.list_groups() })).into_response()
}

#[derive(Deserialize)]
struct GroupBody {
    name: String,
    #[serde(default)]
    description: String,
}

#[derive(Deserialize)]
struct GroupUpdateBody {
    #[serde(default)]
    description: String,
}

async fn create_group(State(st): State<AuthState>, body: Bytes) -> Response {
    let b: GroupBody = match parse(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    if b.description.len() > 500 {
        return bad_request("description may be at most 500 characters".into());
    }
    match st.security.create_group(&b.name, &b.description).await {
        Ok(g) => noted((StatusCode::CREATED, Json(&g)).into_response(), Some(g.name.clone()), ""),
        Err(e) => manage_error(e),
    }
}

async fn update_group(State(st): State<AuthState>, Path(name): Path<String>, body: Bytes) -> Response {
    let b: GroupUpdateBody = match parse(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    if b.description.len() > 500 {
        return bad_request("description may be at most 500 characters".into());
    }
    match st.security.update_group(&name, &b.description).await {
        Ok(g) => Json(g).into_response(),
        Err(e) => manage_error(e),
    }
}

async fn delete_group(State(st): State<AuthState>, Path(name): Path<String>) -> Response {
    match st.security.delete_group(&name).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => manage_error(e),
    }
}

async fn list_rules(State(st): State<AuthState>) -> Response {
    Json(json!({ "rules": st.security.list_rules() })).into_response()
}

#[derive(Deserialize)]
struct RuleBody {
    subject: Subject,
    pattern: String,
    permission: Permission,
}

fn rule_text(subject: &Subject, pattern: &str, p: Permission) -> String {
    format!("{subject} may {} '{pattern}'", perm_text(p))
}

fn perm_text(p: Permission) -> &'static str {
    match p {
        Permission::Read => "read",
        Permission::Write => "write",
        Permission::ReadWrite => "read and write",
    }
}

async fn create_rule(State(st): State<AuthState>, body: Bytes) -> Response {
    let b: RuleBody = match parse(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    match st.security.create_rule(b.subject, &b.pattern, b.permission).await {
        Ok(r) => {
            let detail = rule_text(&r.subject, &r.pattern, r.permission);
            noted((StatusCode::CREATED, Json(&r)).into_response(), Some(r.id.clone()), detail)
        }
        Err(e) => manage_error(e),
    }
}

async fn delete_rule(State(st): State<AuthState>, Path(id): Path<String>) -> Response {
    match st.security.delete_rule(&id).await {
        Ok(r) => noted(StatusCode::NO_CONTENT.into_response(), None, rule_text(&r.subject, &r.pattern, r.permission)),
        Err(e) => manage_error(e),
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
enum CheckSubject {
    User(String),
    ApiKey(String),
    Anonymous,
}

#[derive(Deserialize)]
struct CheckBody {
    subject: CheckSubject,
    metric: String,
}

/// What a user, key or anonymous client may do with one metric, and why.
async fn check(State(st): State<AuthState>, body: Bytes) -> Response {
    let b: CheckBody = match parse(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let p = match &b.subject {
        CheckSubject::Anonymous => Some(Principal::Anonymous),
        CheckSubject::User(n) => st.security.user_principal(n),
        CheckSubject::ApiKey(id) => st.security.key_by_id(id),
    };
    let Some(p) = p else {
        return manage_error(ManageError::NotFound("no such user or api key".into()));
    };
    let metric = b.metric.trim();
    if metric.is_empty() {
        return bad_request("name a metric".into());
    }
    let (read, write, mut reason) = st.security.explain(&p, metric);
    if let CheckSubject::User(n) = &b.subject
        && st.security.get_user(n).is_some_and(|u| u.disabled)
    {
        reason = format!("the user is disabled and cannot sign in; if enabled: {reason}");
        return Json(json!({ "read": false, "write": false, "reason": reason })).into_response();
    }
    Json(json!({ "read": read, "write": write, "reason": reason })).into_response()
}

#[derive(Deserialize)]
struct AuditParams {
    from: Option<i64>,
    to: Option<i64>,
    limit: Option<usize>,
    actor: Option<String>,
    action: Option<String>,
    outcome: Option<String>,
}

/// Most events one request returns.
const AUDIT_MAX: usize = 5000;

async fn audit(State(st): State<AuthState>, Query(q): Query<AuditParams>) -> Response {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
    let to = q.to.unwrap_or(now);
    let from = q.from.unwrap_or(to - 7 * 24 * 3600 * 1000);
    if from > to {
        return bad_request("from must be at or before to".into());
    }
    let outcome = match q.outcome.as_deref().filter(|s| !s.is_empty()) {
        None => None,
        Some(s) => match Outcome::parse(s) {
            Some(o) => Some(o),
            None => return bad_request("outcome must be ok, denied or failed".into()),
        },
    };
    let query = AuditQuery {
        from,
        to,
        limit: q.limit.unwrap_or(500).clamp(1, AUDIT_MAX),
        actor: q.actor.filter(|s| !s.is_empty()),
        action: q.action.filter(|s| !s.is_empty()),
        outcome,
    };
    match st.security.audit_events(&query).await {
        Ok(events) => {
            // Say whether each signature's seal still matches.
            let events: Vec<serde_json::Value> = events
                .into_iter()
                .map(|e| {
                    let intact = e.signature.as_ref().map(|s| s.intact());
                    let mut v = serde_json::to_value(e).unwrap_or_default();
                    if let (Some(ok), Some(sig)) = (intact, v.get_mut("signature")) {
                        sig["intact"] = json!(ok);
                    }
                    v
                })
                .collect();
            Json(json!({ "events": events })).into_response()
        }
        Err(e) => internal(e),
    }
}
