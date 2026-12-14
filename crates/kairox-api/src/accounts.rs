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
//! | `POST   /api/v1/acl`           | `{subject: {kind, name}, pattern, permission, tags?}`   |
//! | `DELETE /api/v1/acl/{id}`      |                                                         |
//! | `POST   /api/v1/acl/check`     | `{subject: {kind: user/api_key/anonymous, name}, metric, tags?}` -> `{read, write, read_tags, write_tags, reason}` |
//! | `GET    /api/v1/audit`         | `?from=&to=&limit=&actor=&action=&outcome=` newest first |
//! | `GET    /api/v1/limits`        | `{limits: [{target: {kind, name}, max_concurrent_queries, ...}]}` |
//! | `PUT    /api/v1/limits/{kind}/{name}` | kind `user`, `group` or `api_key`; `{max_concurrent_queries?, max_points_per_query?, max_query_seconds?, ingest_points_per_second?}`, null or missing = unlimited |

use crate::auth::{AuthState, bad_request, internal, noted, parse};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use kairox_auth::acl::tags_text;
use kairox_auth::{
    AclRule, AuditQuery, ManageError, NewUser, Outcome, Permission, Principal, Subject, TagConditions, UserUpdate,
};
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
        .route("/api/v1/limits", get(list_limits))
        .route("/api/v1/limits/{kind}/{name}", axum::routing::put(set_limits))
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
    /// Only series with these tag values; absent or empty: every series.
    #[serde(default)]
    tags: TagConditions,
}

fn rule_text(r: &AclRule) -> String {
    let cond = if r.tags.is_empty() { String::new() } else { format!(" ({})", tags_text(&r.tags)) };
    format!("{} may {} '{}'{cond}", r.subject, perm_text(r.permission), r.pattern)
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
    match st.security.create_rule_with_tags(b.subject, &b.pattern, b.permission, b.tags).await {
        Ok(r) => {
            let detail = rule_text(&r);
            noted((StatusCode::CREATED, Json(&r)).into_response(), Some(r.id.clone()), detail)
        }
        Err(e) => manage_error(e),
    }
}

async fn delete_rule(State(st): State<AuthState>, Path(id): Path<String>) -> Response {
    match st.security.delete_rule(&id).await {
        Ok(r) => noted(StatusCode::NO_CONTENT.into_response(), None, rule_text(&r)),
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
    /// The tags of one series, to check that series; absent: the metric.
    #[serde(default)]
    tags: Option<kairox_core::Tags>,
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
    let tags = b.tags.filter(|t| !t.is_empty());
    let mut e = st.security.explain(&p, metric, tags.as_ref());
    if let CheckSubject::User(n) = &b.subject
        && st.security.get_user(n).is_some_and(|u| u.disabled)
    {
        e.reason = format!("the user is disabled and cannot sign in; if enabled: {}", e.reason);
        e.read = false;
        e.write = false;
    }
    Json(e).into_response()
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

async fn list_limits(State(st): State<AuthState>) -> Response {
    Json(json!({ "limits": st.security.list_limits() })).into_response()
}

async fn set_limits(State(st): State<AuthState>, Path((kind, name)): Path<(String, String)>, body: Bytes) -> Response {
    use kairox_auth::{LimitTarget, LimitValues};
    let target = match kind.as_str() {
        "user" => LimitTarget::User(name),
        "group" => LimitTarget::Group(name),
        "api_key" => LimitTarget::ApiKey(name),
        _ => return bad_request(format!("unknown kind '{kind}': use user, group or api_key")),
    };
    let v: LimitValues = match parse(&body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let text = |o: Option<u64>| o.map_or_else(|| "unlimited".to_string(), |n| n.to_string());
    let detail = format!(
        "concurrent queries {}, points per query {}, query seconds {}, ingest points/s {}",
        text(v.max_concurrent_queries.map(u64::from)),
        text(v.max_points_per_query),
        text(v.max_query_seconds.map(u64::from)),
        text(v.ingest_points_per_second)
    );
    match st.security.set_limits(target.clone(), v).await {
        Ok(Some(r)) => noted(Json(r).into_response(), Some(target.label()), detail),
        Ok(None) => noted(StatusCode::NO_CONTENT.into_response(), Some(target.label()), "limits removed"),
        Err(e) => manage_error(e),
    }
}
