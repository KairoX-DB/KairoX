//! Electronic signatures on requests (ADR 0021, [`kairox_auth::esign`]).
//!
//! The auth middleware asks [`action_for`] whether a request is an action
//! that can be signed. If it is, the signature block is taken from the
//! `X-KairoX-Signature` header (JSON, or base64url of JSON, for requests
//! without a JSON body) or from a `signature` member of the JSON body
//! (removed before the handler sees the body):
//!
//! ```json
//! {"signature": {"password": "...", "meaning": "Approved", "reason": "sensor replaced"}}
//! ```
//!
//! Without a block, an action the policy requires a signature for gets
//! 428 Precondition Required with `signature_required`, so a client (the web
//! UI's signing dialog) can ask for one and send the request again. A
//! signature given for an action the policy does not require is still
//! checked and recorded.

use axum::{
    Json,
    body::{Body, Bytes},
    extract::Request,
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::Engine;
use kairox_auth::esign::{MEANINGS, SignatureRequest, SignedAction, change_hash};
use kairox_auth::{AuthError, Principal, Security, Signature};
use serde_json::{Value, json};

pub const HEADER: &str = "x-kairox-signature";

/// The kind of signable action a request is, from its method and path.
/// A configuration restore is one only when it is confirmed (a preview
/// changes nothing), and a job only when it restores or deletes stored data;
/// that is checked on the body.
pub fn action_for(method: &Method, path: &str) -> Option<SignedAction> {
    if *method == Method::GET || *method == Method::HEAD || *method == Method::OPTIONS {
        return None;
    }
    let api = path.strip_prefix("/api/v1/")?.trim_end_matches('/');
    let parts: Vec<&str> = api.split('/').collect();
    let del = *method == Method::DELETE;
    use SignedAction::*;
    match parts.as_slice() {
        ["datapoints", "corrections"] => Some(Corrections),
        ["datapoints", "delete"] => Some(Deletes),
        ["metric", _] | ["annotations", _] | ["assets", _] | ["rollups", _] if del => Some(Deletes),
        ["settings"] | ["settings", "reset"] => Some(Settings),
        ["alerts", "rules"] | ["alerts", "rules", "reset"] => Some(Settings),
        ["compression", "rules", ..] => Some(Settings),
        ["acl", "check"] => None,
        ["users", ..] | ["groups", ..] | ["acl", ..] | ["apikeys", ..] | ["lockouts", ..] => Some(Accounts),
        ["connectors", "requests", _, "accept"] => Some(Accounts),
        ["certauth", "inspect"] => None,
        ["certauth", ..] | ["limits", ..] => Some(Accounts),
        ["config", "restore"] => Some(Restores),
        // Only some jobs: [`job_action`] looks at the body.
        ["jobs"] => Some(Restores),
        _ => None,
    }
}

/// The signable action of a submitted job, read exactly as the jobs handler
/// reads it. Dry runs change nothing.
fn job_action(body: &[u8]) -> Option<SignedAction> {
    use kairox_jobs::JobSpec;
    match serde_json::from_slice(body).ok()? {
        JobSpec::DbRestore(r) if !r.dry_run => Some(SignedAction::Restores),
        JobSpec::Compress(c) if !c.dry_run => Some(SignedAction::Deletes),
        _ => None,
    }
}

fn reply(code: StatusCode, msg: impl Into<String>) -> Response {
    (code, Json(json!({ "errors": [msg.into()] }))).into_response()
}

/// 428 asking for a signature.
fn required(action: SignedAction) -> Response {
    (
        StatusCode::PRECONDITION_REQUIRED,
        Json(json!({
            "errors": [format!("this action needs your electronic signature ({} require one)", action.as_str())],
            "signature_required": {"action": action, "meanings": MEANINGS},
        })),
    )
        .into_response()
}

fn parse_block(v: &Value) -> Result<SignatureRequest, Response> {
    serde_json::from_value(v.clone())
        .map_err(|_| reply(StatusCode::BAD_REQUEST, "signature must be {\"password\", \"meaning\", \"reason\"}"))
}

fn from_header(h: &str) -> Result<SignatureRequest, Response> {
    let h = h.trim();
    let text = if h.starts_with('{') {
        h.as_bytes().to_vec()
    } else {
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(h.trim_end_matches('='))
            .map_err(|_| reply(StatusCode::BAD_REQUEST, "X-KairoX-Signature must be JSON or base64url of JSON"))?
    };
    let v: Value = serde_json::from_slice(&text)
        .map_err(|_| reply(StatusCode::BAD_REQUEST, "X-KairoX-Signature must be JSON or base64url of JSON"))?;
    parse_block(&v)
}

/// What the middleware does with a signable request.
pub enum Outcome {
    /// Go on with this request (its body without the signature block) and,
    /// when signed, this signature.
    Go(Box<Request>, Option<Signature>),
    /// Answer with this (refused, or a signature is needed); a failed
    /// signature attempt is returned to be audited.
    Stop(Response, Option<String>),
}

/// Handle the signature of a request that is the signable `action`.
pub async fn check(
    security: &Security,
    principal: &Principal,
    action: SignedAction,
    req: Request,
    source: &str,
) -> Outcome {
    let header_block = req.headers().get(HEADER).map(|v| v.to_str().unwrap_or("").to_string());
    let path_and_query = req.uri().path_and_query().map(|p| p.as_str().to_string()).unwrap_or_default();
    let method = req.method().as_str().to_string();
    let (mut parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, crate::BODY_LIMIT).await {
        Ok(b) => b,
        Err(e) => return Outcome::Stop(reply(StatusCode::BAD_REQUEST, format!("request body: {e}")), None),
    };
    // A JSON object body may carry the block; it is removed before hashing.
    let mut obj = serde_json::from_slice::<Value>(&bytes).ok().filter(Value::is_object);
    let body_block = obj.as_mut().and_then(|o| o.as_object_mut()).and_then(|o| o.remove("signature"));
    let job = parts.uri.path().trim_end_matches('/') == "/api/v1/jobs";
    // Only an object without `confirm` is a preview; any other body is not.
    let mut unsigned = !job
        && action == SignedAction::Restores
        && obj.as_ref().is_some_and(|o| o.get("confirm").is_none_or(Value::is_null));
    let body: Bytes = match (&body_block, &obj) {
        (Some(_), Some(o)) => Bytes::from(serde_json::to_vec(o).unwrap_or_default()),
        _ => bytes,
    };
    let mut action = action;
    if job {
        match job_action(&body) {
            Some(a) => action = a,
            None => unsigned = true,
        }
    }
    parts.headers.remove(header::CONTENT_LENGTH);
    if unsigned {
        return Outcome::Go(Box::new(Request::from_parts(parts, Body::from(body))), None);
    }
    let block = match (body_block, header_block) {
        (Some(v), _) => Some(parse_block(&v)),
        (None, Some(h)) => Some(from_header(&h)),
        (None, None) => None,
    };
    let sig = match block {
        None if security.signature_policy().required(action) => return Outcome::Stop(required(action), None),
        None => None,
        Some(Err(r)) => return Outcome::Stop(r, None),
        Some(Ok(b)) => {
            let hash = change_hash(&method, &path_and_query, &body);
            match security.sign_from(principal, &b, action, hash, source).await {
                Ok(s) => Some(s),
                Err(AuthError::Forbidden(m) | AuthError::Unauthenticated(m)) => {
                    return Outcome::Stop(reply(StatusCode::FORBIDDEN, m.clone()), Some(m));
                }
            }
        }
    };
    parts.headers.remove(HEADER);
    let mut req = Request::from_parts(parts, Body::from(body));
    if let Some(s) = &sig {
        req.extensions_mut().insert(s.clone());
    }
    Outcome::Go(Box::new(req), sig)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions() {
        let a = |m: Method, p: &str| action_for(&m, p).map(SignedAction::as_str);
        assert_eq!(a(Method::POST, "/api/v1/datapoints/corrections"), Some("corrections"));
        assert_eq!(a(Method::POST, "/api/v1/datapoints/delete"), Some("deletes"));
        assert_eq!(a(Method::DELETE, "/api/v1/metric/cpu"), Some("deletes"));
        assert_eq!(a(Method::DELETE, "/api/v1/annotations/1"), Some("deletes"));
        assert_eq!(a(Method::PUT, "/api/v1/assets/1"), None);
        assert_eq!(a(Method::PATCH, "/api/v1/settings"), Some("settings"));
        assert_eq!(a(Method::PUT, "/api/v1/alerts/rules"), Some("settings"));
        assert_eq!(a(Method::POST, "/api/v1/alerts/x/acknowledge"), None);
        assert_eq!(a(Method::POST, "/api/v1/users"), Some("accounts"));
        assert_eq!(a(Method::DELETE, "/api/v1/apikeys/ab"), Some("accounts"));
        assert_eq!(a(Method::POST, "/api/v1/acl/check"), None);
        assert_eq!(a(Method::POST, "/api/v1/config/restore"), Some("restores"));
        assert_eq!(a(Method::PUT, "/api/v1/certauth"), Some("accounts"));
        assert_eq!(a(Method::POST, "/api/v1/certauth/mappings"), Some("accounts"));
        assert_eq!(a(Method::POST, "/api/v1/certauth/inspect"), None);
        assert_eq!(a(Method::PUT, "/api/v1/limits/user/bob"), Some("accounts"));
        assert_eq!(a(Method::POST, "/api/v1/jobs/x/cancel"), None);
        assert_eq!(a(Method::POST, "/api/v1/datapoints"), None);
        assert_eq!(a(Method::GET, "/api/v1/users"), None);
    }

    #[test]
    fn jobs() {
        let a = |b: &str| job_action(b.as_bytes()).map(SignedAction::as_str);
        assert_eq!(a(r#"{"type":"db_restore","snapshot":"x","confirm":"RESTORE"}"#), Some("restores"));
        // Whatever form the handler accepts.
        assert_eq!(a(r#"["db_restore","x","merge",false,"RESTORE"]"#), Some("restores"));
        assert_eq!(a(r#"{"type":"db_restore","snapshot":"x","dry_run":true}"#), None);
        assert_eq!(a(r#"{"type":"db_snapshot"}"#), None);
        assert_eq!(a("not json"), None);
    }

    #[test]
    fn header_forms() {
        let json = r#"{"password":"p","meaning":"Approved","reason":"r"}"#;
        assert_eq!(from_header(json).ok().unwrap().meaning, "Approved");
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json);
        assert_eq!(from_header(&b64).ok().unwrap().reason, "r");
        assert!(from_header("%%%").is_err());
    }
}
