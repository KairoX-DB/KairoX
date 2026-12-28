//! Client-certificate login settings (administrators only; ADR 0020).
//!
//! | Endpoint                                 | Notes                                                  |
//! |------------------------------------------|--------------------------------------------------------|
//! | `GET    /api/v1/certauth`                | mode, CA certificates, mappings, whether HTTPS is on   |
//! | `PUT    /api/v1/certauth`                | `{mode?, ca_pem?}`: `ca_pem: ""` removes the CA         |
//! | `POST   /api/v1/certauth/mappings`       | `{field, value, target: {kind: user/api_key, name}}`   |
//! | `DELETE /api/v1/certauth/mappings/{id}`  |                                                        |
//! | `POST   /api/v1/certauth/inspect`        | `{pem}`: what a certificate says, whether the CA trusts it and whom it signs in as |
//!
//! The HTTPS listener picks up a changed CA or mode within seconds on every
//! node (the records are shared like the other security records).

use crate::auth::{AuthState, bad_request, internal, noted, parse};
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{ConnectInfo, Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use axum_server::tls::TlsInfo;
use kairox_auth::ManageError;
use kairox_auth::cert::{CertField, CertMode, CertTarget, inspect, pem_ders};
use serde::Deserialize;
use serde_json::{Value as J, json};
use std::net::SocketAddr;
use std::sync::Arc;

pub fn routes(st: AuthState) -> Router {
    Router::new()
        .route("/api/v1/certauth", get(get_settings).put(put_settings))
        .route("/api/v1/certauth/mappings", post(create_mapping))
        .route("/api/v1/certauth/mappings/{id}", delete(delete_mapping))
        .route("/api/v1/certauth/inspect", post(inspect_cert))
        .with_state(st)
}

fn manage_error(e: ManageError) -> Response {
    match e {
        ManageError::Invalid(m) => bad_request(m),
        ManageError::NotFound(m) => (StatusCode::NOT_FOUND, Json(json!({ "errors": [m] }))).into_response(),
        ManageError::Storage(e) => internal(e),
    }
}

fn view(st: &AuthState) -> J {
    let c = st.security.cert_auth();
    let ca: Vec<J> = c
        .ca_ders()
        .iter()
        .filter_map(|d| inspect(d).ok())
        .map(|i| serde_json::to_value(i).unwrap_or_default())
        .collect();
    let mappings: Vec<J> = st
        .security
        .list_cert_mappings()
        .into_iter()
        .map(|m| {
            let mut v = serde_json::to_value(&m).unwrap_or_default();
            v["target_label"] = json!(match &m.target {
                CertTarget::User(n) => format!("user:{n}"),
                CertTarget::ApiKey(id) => format!("api_key:{id}"),
            });
            v
        })
        .collect();
    json!({
        "mode": c.mode,
        "active": c.active(),
        "https": st.secure_cookie,
        "ca": ca,
        "updated": c.updated,
        "mappings": mappings,
    })
}

async fn get_settings(State(st): State<AuthState>) -> Response {
    Json(view(&st)).into_response()
}

#[derive(Deserialize)]
struct SettingsBody {
    mode: Option<CertMode>,
    ca_pem: Option<String>,
}

async fn put_settings(
    State(st): State<AuthState>,
    tls: Option<Extension<Arc<TlsInfo>>>,
    from: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> Response {
    let b: SettingsBody = match parse(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    if b.mode.is_some_and(|m| m != CertMode::Off) && !st.secure_cookie {
        return bad_request(
            "client certificates need HTTPS: set the HTTPS certificate under Settings, Web server first".into(),
        );
    }
    // Requiring certificates from a browser that has none would lock the
    // administrator out at once (the server's own address excepted).
    let has_cert = tls.is_some_and(|t| !t.0.peer_certificates.is_empty());
    let local = from.is_some_and(|c| c.0.0.ip().is_loopback()) && !crate::auth::proxied(&headers);
    if b.mode == Some(CertMode::Required) && st.security.cert_auth().mode != CertMode::Required && !has_cert && !local {
        return bad_request(
            "this browser did not send a client certificate, so requiring one would lock you out: install your certificate, reload the page (mode optional), then require certificates".into(),
        );
    }
    let mut what = vec![];
    if let Some(m) = b.mode {
        what.push(format!("mode {}", serde_json::to_value(m).unwrap_or_default().as_str().unwrap_or("")));
    }
    if let Some(p) = &b.ca_pem {
        what.push(if p.trim().is_empty() {
            "CA removed".to_string()
        } else {
            let subjects: Vec<String> = pem_ders(p).iter().filter_map(|d| inspect(d).ok()).map(|i| i.subject).collect();
            format!("CA uploaded: {}", subjects.join("; "))
        });
    }
    match st.security.set_cert_auth(b.mode, b.ca_pem).await {
        Ok(_) => noted(Json(view(&st)).into_response(), None, what.join("; ")),
        Err(e) => manage_error(e),
    }
}

#[derive(Deserialize)]
struct MappingBody {
    field: CertField,
    value: String,
    target: CertTarget,
}

async fn create_mapping(State(st): State<AuthState>, body: Bytes) -> Response {
    let b: MappingBody = match parse(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    match st.security.create_cert_mapping(b.field, &b.value, b.target).await {
        Ok(m) => {
            let detail = format!("{} signs in as {:?}", m.text(), m.target);
            noted((StatusCode::CREATED, Json(&m)).into_response(), Some(m.id.clone()), detail)
        }
        Err(e) => manage_error(e),
    }
}

async fn delete_mapping(State(st): State<AuthState>, Path(id): Path<String>) -> Response {
    match st.security.delete_cert_mapping(&id).await {
        Ok(m) => noted(StatusCode::NO_CONTENT.into_response(), None, m.text()),
        Err(e) => manage_error(e),
    }
}

#[derive(Deserialize)]
struct InspectBody {
    pem: String,
}

/// Does a CA bundle (DER) vouch for this certificate chain, now?
fn trusted(ca: &[Vec<u8>], chain: &[Vec<u8>]) -> Result<(), String> {
    use rustls::pki_types::{CertificateDer, UnixTime};
    if ca.is_empty() {
        return Err("no CA is uploaded".into());
    }
    let mut roots = rustls::RootCertStore::empty();
    for d in ca {
        roots.add(CertificateDer::from(d.clone())).map_err(|e| e.to_string())?;
    }
    let v =
        rustls::server::WebPkiClientVerifier::builder_with_provider(std::sync::Arc::new(roots), crate::tls::provider())
            .build()
            .map_err(|e| e.to_string())?;
    let leaf = CertificateDer::from(chain[0].clone());
    let rest: Vec<CertificateDer> = chain[1..].iter().map(|d| CertificateDer::from(d.clone())).collect();
    v.verify_client_cert(&leaf, &rest, UnixTime::now()).map(|_| ()).map_err(|e| e.to_string())
}

/// What a certificate says, whether the uploaded CA trusts it, and whom it
/// would sign in as: for setting up mappings.
async fn inspect_cert(State(st): State<AuthState>, body: Bytes) -> Response {
    let b: InspectBody = match parse(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let chain = pem_ders(&b.pem);
    let Some(leaf) = chain.first() else {
        return bad_request("no certificate found: paste the client certificate as PEM".into());
    };
    let info = match inspect(leaf) {
        Ok(i) => i,
        Err(e) => return bad_request(e),
    };
    let trust = trusted(&st.security.cert_auth().ca_ders(), &chain);
    let login = st.security.cert_login(leaf).ok();
    let mapping = login.as_ref().and_then(|l| l.mapping.clone());
    let principal = login.and_then(|l| l.principal).map(|p| p.label());
    Json(json!({
        "certificate": info,
        "trusted": trust.is_ok(),
        "trust_error": trust.err(),
        "mapping": mapping,
        "signs_in_as": principal,
    }))
    .into_response()
}
