//! HTTPS with a throwaway CA-signed certificate.

use kairox_api::tls::{provider, server_config};
use kairox_storage::memory::MemoryStore;
use rustls::pki_types::{CertificateDer, ServerName};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

struct Pki {
    _dir: tempfile::TempDir,
    cert: std::path::PathBuf,
    key: std::path::PathBuf,
    der: CertificateDer<'static>,
}

fn pki() -> Pki {
    // A CA, and a server certificate for localhost signed by it.
    let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let issuer = rcgen::Issuer::new(ca_params, ca_key);
    let leaf_key = rcgen::KeyPair::generate().unwrap();
    let leaf =
        rcgen::CertificateParams::new(vec!["localhost".to_string()]).unwrap().signed_by(&leaf_key, &issuer).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let cert = dir.path().join("server.pem");
    let key = dir.path().join("server.key");
    std::fs::write(&cert, leaf.pem()).unwrap();
    std::fs::write(&key, leaf_key.serialize_pem()).unwrap();
    Pki { der: ca.der().clone(), cert, key, _dir: dir }
}

fn connector(p: &Pki) -> TlsConnector {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(p.der.clone()).unwrap();
    let cfg = rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    TlsConnector::from(Arc::new(cfg))
}

#[tokio::test]
async fn https() {
    kairox_api::tls::install_default_provider();
    let p = pki();
    let cfg = server_config(&p.cert, &p.key, &[b"http/1.1"]).unwrap();
    let app = kairox_api::router(Arc::new(MemoryStore::new()));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let rustls = axum_server::tls_rustls::RustlsConfig::from_config(cfg);
    let server = axum_server::from_tcp_rustls(listener, rustls).unwrap();
    tokio::spawn(server.serve(app.into_make_service()));

    let tcp = TcpStream::connect(addr).await.unwrap();
    let mut s = connector(&p).connect(ServerName::try_from("localhost").unwrap(), tcp).await.unwrap();
    s.write_all(b"GET /api/v1/version HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").await.unwrap();
    let mut out = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut out)).await.unwrap().ok();
    let text = String::from_utf8_lossy(&out);
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    assert!(text.contains("KairoX"), "{text}");
}

/// A client certificate for `cn` signed by a new CA: (CA PEM, client cert
/// PEM, client key PEM).
fn client_pki(cn: &str) -> (String, String, String) {
    let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    ca_params.distinguished_name.push(rcgen::DnType::CommonName, "Plant client CA");
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let issuer = rcgen::Issuer::new(ca_params, ca_key);
    let mut p = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    p.distinguished_name.push(rcgen::DnType::CommonName, cn);
    p.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ClientAuth];
    let key = rcgen::KeyPair::generate().unwrap();
    let leaf = p.signed_by(&key, &issuer).unwrap();
    (ca.pem(), leaf.pem(), key.serialize_pem())
}

async fn https_get(
    addr: std::net::SocketAddr,
    p: &Pki,
    client: Option<(&str, &str)>,
    path: &str,
) -> std::io::Result<String> {
    use rustls::pki_types::PrivateKeyDer;
    use rustls::pki_types::pem::PemObject;
    let mut roots = rustls::RootCertStore::empty();
    roots.add(p.der.clone()).unwrap();
    let b = rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots);
    let cfg = match client {
        None => b.with_no_client_auth(),
        Some((cert, key)) => {
            let certs: Vec<CertificateDer> =
                CertificateDer::pem_slice_iter(cert.as_bytes()).map(|c| c.unwrap()).collect();
            b.with_client_auth_cert(certs, PrivateKeyDer::from_pem_slice(key.as_bytes()).unwrap()).unwrap()
        }
    };
    let tcp = TcpStream::connect(addr).await?;
    let mut s = TlsConnector::from(Arc::new(cfg)).connect(ServerName::try_from("localhost").unwrap(), tcp).await?;
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").as_bytes()).await?;
    let mut out = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut out)).await.map_err(std::io::Error::other)??;
    Ok(String::from_utf8_lossy(&out).to_string())
}

#[tokio::test]
async fn client_certificate_login() {
    use kairox_auth::cert::{CertField, CertMode, CertTarget};
    use kairox_auth::{AccessMode, AuditQuery, NewUser, Security};
    kairox_api::tls::install_default_provider();
    let p = pki();
    let (ca, cert, key) = client_pki("line1-collector");
    let (_, stranger, stranger_key) = client_pki("line1-collector");
    let security = Arc::new(Security::in_memory(AccessMode::Authenticated));
    security.setup(&security.setup_token().unwrap(), "correct horse battery").await.unwrap();
    let user = NewUser {
        name: "op".into(),
        password: "a long password".into(),
        admin: false,
        groups: vec![],
        full_name: String::new(),
    };
    security.create_user(user).await.unwrap();
    security.set_cert_auth(Some(CertMode::Optional), Some(ca)).await.unwrap();
    security.create_cert_mapping(CertField::Subject, "line1-collector", CertTarget::User("op".into())).await.unwrap();

    let cas = security.cert_auth().ca_ders();
    let cfg = kairox_api::tls::server_config_with_clients(&p.cert, &p.key, &[b"http/1.1"], &cas).unwrap();
    let opts = kairox_api::ApiOptions {
        security: security.clone(),
        secure_cookie: true,
        ui_dir: None,
        admin: true,
        jobs: None,
    };
    let app = kairox_api::router_with(
        kairox_api::Api::new(Arc::new(MemoryStore::new()), kairox_api::Limits::default()),
        opts,
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let server =
        axum_server::from_tcp_rustls(listener, axum_server::tls_rustls::RustlsConfig::from_config(cfg)).unwrap();
    tokio::spawn(server.serve(app.into_make_service_with_connect_info::<std::net::SocketAddr>()));

    // The mapped certificate signs in as the user.
    let r = https_get(addr, &p, Some((&cert, &key)), "/api/v1/auth/status").await.unwrap();
    assert!(r.contains(r#""kind":"user""#) && r.contains(r#""name":"op""#), "{r}");
    let r = https_get(addr, &p, Some((&cert, &key)), "/api/v1/metricnames").await.unwrap();
    assert!(r.starts_with("HTTP/1.1 200"), "{r}");
    // Without a certificate: anonymous, so refused in authenticated mode.
    let r = https_get(addr, &p, None, "/api/v1/metricnames").await.unwrap();
    assert!(r.starts_with("HTTP/1.1 401"), "{r}");
    // A certificate from another CA fails the handshake.
    let r = https_get(addr, &p, Some((&stranger, &stranger_key)), "/api/v1/auth/status").await;
    assert!(r.is_err() || !r.as_ref().unwrap().starts_with("HTTP/1.1 200"), "{r:?}");

    // Audited once, not per request.
    let q = AuditQuery {
        from: 0,
        to: i64::MAX,
        limit: 100,
        actor: None,
        action: Some("auth.certificate".into()),
        outcome: None,
    };
    let events = security.audit_events(&q).await.unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].actor, "user:op");
    assert!(events[0].detail.contains("subject 'line1-collector'"), "{events:?}");
}

#[tokio::test]
async fn required_client_certificates() {
    use axum::body::Body;
    use axum::extract::ConnectInfo;
    use axum::http::Request;
    use kairox_auth::cert::CertMode;
    use kairox_auth::{AccessMode, Security};
    use tower::ServiceExt;
    let (ca, _, _) = client_pki("x");
    let security = Arc::new(Security::in_memory(AccessMode::Passwordless));
    security.set_cert_auth(Some(CertMode::Required), Some(ca)).await.unwrap();
    let opts = kairox_api::ApiOptions { security, secure_cookie: true, ui_dir: None, admin: true, jobs: None };
    let app = kairox_api::router_with(
        kairox_api::Api::new(Arc::new(MemoryStore::new()), kairox_api::Limits::default()),
        opts,
    );
    let call = |path: &str, from: &str| {
        let mut r = Request::get(path).body(Body::empty()).unwrap();
        r.extensions_mut().insert(ConnectInfo(from.parse::<std::net::SocketAddr>().unwrap()));
        app.clone().oneshot(r)
    };
    let r = call("/api/v1/metricnames", "10.1.2.3:5000").await.unwrap();
    assert_eq!(r.status(), 401, "no certificate from the network");
    assert_eq!(call("/api/v1/health/check", "10.1.2.3:5000").await.unwrap().status(), 204);
    assert_eq!(call("/api/v1/auth/status", "10.1.2.3:5000").await.unwrap().status(), 200);
    assert_eq!(call("/api/v1/metricnames", "127.0.0.1:5000").await.unwrap().status(), 200, "the server itself");
}

#[tokio::test]
async fn certificate_settings_api() {
    use axum::body::Body;
    use axum::http::Request;
    use base64::Engine;
    use kairox_auth::{AccessMode, Security};
    use kairox_integration_tests::send_full;
    use serde_json::json;
    let security = Arc::new(Security::in_memory(AccessMode::Authenticated));
    security.setup(&security.setup_token().unwrap(), "correct horse battery").await.unwrap();
    let opts = kairox_api::ApiOptions { security, secure_cookie: true, ui_dir: None, admin: true, jobs: None };
    let app = kairox_api::router_with(
        kairox_api::Api::new(Arc::new(MemoryStore::new()), kairox_api::Limits::default()),
        opts,
    );
    let admin = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("admin:correct horse battery"));
    let call = |m: &str, path: &str, body: Option<serde_json::Value>| {
        let b = Request::builder().method(m).uri(path).header("authorization", &admin);
        let r = match body {
            Some(v) => b.header("content-type", "application/json").body(Body::from(v.to_string())),
            None => b.body(Body::empty()),
        };
        send_full(&app, r.unwrap())
    };
    let (s, _, v) = call("GET", "/api/v1/certauth", None).await;
    assert_eq!(s, 200);
    assert_eq!((v["mode"].as_str(), v["https"].as_bool()), (Some("off"), Some(true)));
    let (s, _, e) = call("PUT", "/api/v1/certauth", Some(json!({"mode": "required"}))).await;
    assert_eq!(s, 400, "a CA first: {e}");
    let (ca, cert, _) = client_pki("collector-7");
    let (s, _, v) = call("PUT", "/api/v1/certauth", Some(json!({"mode": "optional", "ca_pem": ca}))).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["ca"][0]["common_name"], "Plant client CA");
    assert_eq!(v["active"], true);
    let (s, _, e) = call("PUT", "/api/v1/certauth", Some(json!({"mode": "required"}))).await;
    assert_eq!(s, 400, "no certificate in this request, so requiring one would lock the admin out: {e}");
    let (_, _, k) = call("POST", "/api/v1/apikeys", Some(json!({"name": "c7", "permission": "write"}))).await;
    let key_id = k["key"]["id"].as_str().unwrap().to_string();
    let (s, _, i) = call("POST", "/api/v1/certauth/inspect", Some(json!({"pem": cert}))).await;
    assert_eq!(s, 200, "{i}");
    assert_eq!((i["trusted"].as_bool(), &i["signs_in_as"]), (Some(true), &json!(null)));
    let fp = i["certificate"]["fingerprint"].as_str().unwrap().to_string();
    let m = json!({"field": "fingerprint", "value": fp, "target": {"kind": "api_key", "name": key_id}});
    let (s, _, m) = call("POST", "/api/v1/certauth/mappings", Some(m)).await;
    assert_eq!(s, 201, "{m}");
    let (_, _, i) = call("POST", "/api/v1/certauth/inspect", Some(json!({"pem": cert}))).await;
    assert_eq!(i["signs_in_as"], format!("api_key:{key_id}"));
    let (_, _, v) = call("GET", "/api/v1/certauth", None).await;
    assert_eq!(v["mappings"][0]["target_label"], format!("api_key:{key_id}"));
    let (s, _, _) = call("DELETE", &format!("/api/v1/certauth/mappings/{}", m["id"].as_str().unwrap()), None).await;
    assert_eq!(s, 204);
    let (_, _, a) = call("GET", "/api/v1/audit?action=certauth", None).await;
    let actions: Vec<&str> = a["events"].as_array().unwrap().iter().map(|e| e["action"].as_str().unwrap()).collect();
    assert!(
        actions.contains(&"certauth.update")
            && actions.contains(&"certauth.map")
            && actions.contains(&"certauth.unmap"),
        "{actions:?}"
    );
}
