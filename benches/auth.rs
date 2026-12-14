//! Cost of authentication on the REST write path: the same 1,000-point
//! request in passwordless mode (no credentials) and in authenticated mode
//! (Bearer API key, and Basic with the admin password, cached after the
//! first Argon2 check), and with a key under an ingest rate limit.

use axum::body::Body;
use axum::http::Request;
use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use kairox_api::{Api, ApiOptions, Limits, router_with};
use kairox_auth::{AccessMode, LimitTarget, LimitValues, Permission, Security};
use kairox_storage::memory::MemoryStore;
use std::sync::Arc;
use tower::ServiceExt;

const PASSWORD: &str = "bench password 123";

fn body() -> String {
    let dps: Vec<String> = (0..1000).map(|i| format!("[{},{}]", 1_700_000_000_000i64 + i, i)).collect();
    format!(r#"[{{"name":"bench.m","tags":{{"h":"a"}},"datapoints":[{}]}}]"#, dps.join(","))
}

fn auth(c: &mut Criterion) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let body = body();
    let mut g = c.benchmark_group("rest_write_1k_points");
    g.throughput(Throughput::Elements(1000));
    for (name, mode) in [("passwordless", AccessMode::Passwordless), ("authenticated", AccessMode::Authenticated)] {
        let security = Arc::new(Security::in_memory(mode));
        let (header, basic, limited) = rt.block_on(async {
            security.setup(&security.setup_token().unwrap(), PASSWORD).await.unwrap();
            let (_, key) = security.create_key("bench", Permission::Write, vec![]).await.unwrap();
            // A key with an ingest rate limit (too high to refuse): the cost
            // of the per-caller limit check (ADR 0020).
            let (k, lkey) = security.create_key("limited", Permission::Write, vec![]).await.unwrap();
            let rate = LimitValues { ingest_points_per_second: Some(u64::MAX >> 12), ..Default::default() };
            security.set_limits(LimitTarget::ApiKey(k.id), rate).await.unwrap();
            (format!("Bearer {key}"), format!("Basic {}", b64(&format!("admin:{PASSWORD}"))), format!("Bearer {lkey}"))
        });
        let app = router_with(
            Api::new(Arc::new(MemoryStore::new()), Limits::default()),
            ApiOptions { security, secure_cookie: false, ui_dir: None, admin: true, jobs: None },
        );
        let variants: Vec<(&str, Option<String>)> = if mode == AccessMode::Passwordless {
            vec![("none", None)]
        } else {
            vec![
                ("bearer", Some(header.clone())),
                ("basic", Some(basic.clone())),
                ("bearer_rate_limited", Some(limited.clone())),
            ]
        };
        for (cred, h) in variants {
            g.bench_function(format!("{name}_{cred}"), |b| {
                b.to_async(&rt).iter(|| {
                    let mut r = Request::post("/api/v1/datapoints").header("content-type", "application/json");
                    if let Some(h) = &h {
                        r = r.header("authorization", h);
                    }
                    let req = r.body(Body::from(body.clone())).unwrap();
                    let app = app.clone();
                    async move {
                        let res = app.oneshot(req).await.unwrap();
                        assert_eq!(res.status(), 204);
                    }
                })
            });
        }
    }
    g.finish();
}

fn b64(s: &str) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let b = s.as_bytes();
    let mut out = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

criterion_group!(benches, auth);
criterion_main!(benches);
