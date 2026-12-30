//! `/api/v1/events`: what KairoX passes on to the events add-on, and what
//! it refuses. The add-on here is a small stand-in that says what it got;
//! the add-on's own repository tests saving and searching.

use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::response::IntoResponse;
use axum::{Json, Router, body::Body};
use base64::Engine;
use kairox_api::{Api, ApiOptions, Limits, events::Events, router_with};
use kairox_auth::security::random_token;
use kairox_auth::{AccessMode, Security};
use kairox_integration_tests::send_full;
use kairox_storage::memory::MemoryStore;
use serde_json::{Value, json};
use std::sync::{Arc, LazyLock, Mutex};

// Made anew for every run, so that no password or token is written in the code.
static TOKEN: LazyLock<String> = LazyLock::new(|| random_token(32));
static ADMIN_PW: LazyLock<String> = LazyLock::new(|| random_token(16));
static USER_PW: LazyLock<String> = LazyLock::new(|| random_token(16));

type Seen = Arc<Mutex<Vec<(Method, String, Value)>>>;

/// Answers like the add-on and keeps what it was asked.
async fn stand_in(State(seen): State<Seen>, req: Request) -> axum::response::Response {
    if req.headers().get("authorization").is_none_or(|a| a != &format!("Bearer {}", *TOKEN)) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let (p, b) = req.into_parts();
    let b = axum::body::to_bytes(b, 1 << 20).await.unwrap();
    let body = serde_json::from_slice(&b).unwrap_or(Value::Null);
    let path = p.uri.path().to_string();
    let answer = match path.as_str() {
        "/events/streams" => json!({"streams": [
            {"name": "boiler01", "retention_days": null}, {"name": "secret", "retention_days": 30}]}),
        "/status" => json!({"version": "0.1.0", "cassandra": true, "problem": null, "waiting": 0}),
        // A version from before alarms knows no such address.
        p if p.starts_with("/alarms") && body["old"] == true => {
            return (StatusCode::NOT_FOUND, Json(json!({"errors": ["no such address"]}))).into_response();
        }
        _ => json!({"ok": true}),
    };
    seen.lock().unwrap().push((p.method, path, body));
    Json(answer).into_response()
}

struct T {
    app: Router,
    seen: Seen,
}

async fn start(token: &str) -> T {
    let seen = Seen::default();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let addon = Router::new().fallback(stand_in).with_state(seen.clone());
    tokio::spawn(async move { axum::serve(l, addon).await.unwrap() });
    T { app: app(Some(Events::new(url, token.into(), Err("no helper in tests".into())))).await, seen }
}

async fn app(events: Option<Events>) -> Router {
    let security = Arc::new(Security::in_memory(AccessMode::Authenticated));
    let api = Api::new(Arc::new(MemoryStore::new()), Limits::default());
    if let Some(e) = events {
        api.set_events(e);
    }
    security.setup(&security.setup_token().unwrap(), &ADMIN_PW).await.unwrap();
    router_with(api, ApiOptions { security, secure_cookie: false, ui_dir: None, admin: true, jobs: None })
}

async fn call(app: &Router, who: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    let pw = if who == "admin" { &*ADMIN_PW } else { &*USER_PW };
    let auth = base64::engine::general_purpose::STANDARD.encode(format!("{who}:{pw}"));
    let mut req = axum::http::Request::builder().method(method).uri(path);
    if !who.is_empty() {
        req = req.header("authorization", format!("Basic {auth}"));
    }
    let (s, _, v) = send_full(app, req.body(Body::from(body.to_string())).unwrap()).await;
    (s, v)
}

impl T {
    /// A user with one rule.
    async fn user(&self, name: &str, pattern: &str, permission: &str) {
        let (s, e) =
            call(&self.app, "admin", "POST", "/api/v1/users", json!({"name": name, "password": *USER_PW})).await;
        assert_eq!(s, 201, "{e}");
        let rule = json!({"subject": {"kind": "user", "name": name}, "pattern": pattern, "permission": permission});
        let (s, e) = call(&self.app, "admin", "POST", "/api/v1/acl", rule).await;
        assert_eq!(s, 201, "{e}");
    }

    fn last(&self) -> (Method, String, Value) {
        self.seen.lock().unwrap().last().cloned().unwrap()
    }

    fn requests(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

fn event(stream: Option<&str>) -> Value {
    let mut e = json!({"time": "2026-12-29T08:30:00Z", "source": "TIC101"});
    if let Some(s) = stream {
        e["stream"] = s.into();
    }
    e
}

#[tokio::test]
async fn writing_needs_every_stream() {
    let t = start(&TOKEN).await;
    t.user("writer", "event:boiler*", "write").await;
    t.user("other", "boiler*", "read_write").await;
    let send = |who: &'static str, body: Value| {
        let app = t.app.clone();
        async move { call(&app, who, "POST", "/api/v1/events", body).await.0 }
    };
    let good = json!({"stream": "boiler01", "events": [event(None), event(Some("boiler02"))]});
    assert_eq!(send("writer", good.clone()).await, 200);
    assert_eq!(t.last(), (Method::POST, "/events".into(), good.clone()));
    assert_eq!(send("writer", json!([event(Some("boiler01"))])).await, 200);

    let n = t.requests();
    // One stream hidden among allowed ones, in either form.
    assert_eq!(
        send("writer", json!({"stream": "boiler01", "events": [event(None), event(Some("secret"))]})).await,
        403
    );
    assert_eq!(send("writer", json!([event(Some("boiler01")), event(Some("secret"))])).await, 403);
    // A metric rule says nothing about streams.
    assert_eq!(send("other", good.clone()).await, 403);
    assert_eq!(send("", good).await, 401);
    assert_eq!(send("writer", json!({"stream": "boiler01"})).await, 400);
    assert_eq!(t.requests(), n, "nothing refused reaches the add-on");
}

#[tokio::test]
async fn each_event_is_a_point_too() {
    let t = start(&TOKEN).await;
    t.user("writer", "event:boiler*", "write").await;
    let body = json!({"stream": "boiler01", "events": [
        {"time": "2026-12-29T14:00:00.125999+05:30", "id": "a", "type": "Setpoint", "category": "action",
         "source": "TIC101", "severity": 300, "message": "Setpoint changed", "user": "asha", "attributes": {"old": 400}},
        // Microseconds, another stream and nothing else.
        {"time": 1_798_533_001_000_000_i64, "stream": "boiler02", "source": ""},
    ]});
    // Twice, as a sender does that got no answer.
    for _ in 0..2 {
        assert_eq!(call(&t.app, "writer", "POST", "/api/v1/events", body.clone()).await.0, 200);
    }
    let ask = |who: &'static str| {
        let q = json!({"start_absolute": 1_798_533_000_000_i64, "end_absolute": 1_798_533_002_000_i64,
            "metrics": [{"name": "events", "tags": {}, "group_by": [{"name": "tag", "tags": ["stream"]}]}]});
        let app = t.app.clone();
        async move { call(&app, who, "POST", "/api/v1/datapoints/query", q).await }
    };
    let (s, v) = ask("admin").await;
    assert_eq!(s, 200, "{v}");
    let r = v["queries"][0]["results"].as_array().unwrap();
    assert_eq!(r.len(), 2, "{v}");
    assert_eq!(r[0]["values"], json!([[1_798_533_000_125_i64, 1]]));
    let tags = json!({"stream": ["boiler01"], "type": ["Setpoint"], "category": ["action"],
        "source": ["TIC101"], "severity": ["300"]});
    assert_eq!(r[0]["tags"], tags, "no id, message or user");
    assert_eq!(r[1]["values"], json!([[1_798_533_001_000_i64, 1]]));
    assert_eq!(r[1]["tags"], json!({"stream": ["boiler02"]}));
    // Writing events gives no right to read the metric.
    assert_eq!(ask("writer").await.0, 403);
}

#[tokio::test]
async fn reading_shows_only_allowed_streams() {
    let t = start(&TOKEN).await;
    t.user("reader", "event:boiler01", "read").await;
    let path = "/api/v1/events/streams";
    let (s, v) = call(&t.app, "reader", "GET", path, Value::Null).await;
    assert_eq!((s, v), (200, json!({"streams": [{"name": "boiler01", "retention_days": null}]})));
    let (_, v) = call(&t.app, "admin", "GET", path, Value::Null).await;
    assert_eq!(v["streams"].as_array().unwrap().len(), 2);

    for path in ["/api/v1/events/query", "/api/v1/events/count"] {
        // No stream named: only those the caller may read are asked for.
        for body in [json!({}), json!({"filter": {}}), json!({"filter": {"streams": []}})] {
            assert_eq!(call(&t.app, "reader", "POST", path, body).await.0, 200);
            assert_eq!(t.last().2["filter"]["streams"], json!(["boiler01"]));
        }
        let q = |s: Value| json!({"filter": {"streams": s, "text": "x"}});
        assert_eq!(call(&t.app, "reader", "POST", path, q(json!(["boiler01"]))).await.0, 200);
        assert_eq!(t.last().2, q(json!(["boiler01"])));
        let n = t.requests();
        // A stream that exists and one that doesn't are refused alike.
        for s in ["secret", "nothing"] {
            let (code, v) = call(&t.app, "reader", "POST", path, q(json!(["boiler01", s]))).await;
            assert_eq!(code, 403, "{v}");
        }
        assert_eq!(call(&t.app, "reader", "POST", path, q(json!("secret"))).await.0, 400);
        assert_eq!(call(&t.app, "reader", "POST", path, q(json!([1]))).await.0, 400);
        assert_eq!(t.requests(), n);
    }
    // Reading is not writing.
    let e = json!([event(Some("boiler01"))]);
    assert_eq!(call(&t.app, "reader", "POST", "/api/v1/events", e).await.0, 403);
    // A caller without any stream gets an empty answer.
    t.user("nobody", "plant.*", "read").await;
    let (s, v) = call(&t.app, "nobody", "POST", "/api/v1/events/query", json!({})).await;
    assert_eq!((s, v["events"].clone()), (200, json!([])));
}

#[tokio::test]
async fn alarms_follow_the_rules_of_their_stream() {
    let t = start(&TOKEN).await;
    t.user("writer", "event:boiler*", "write").await;
    t.user("reader", "event:boiler01", "read").await;
    let post = |who: &'static str, path: &str, body: Value| {
        let (app, path) = (t.app.clone(), path.to_string());
        async move { call(&app, who, "POST", &path, body).await }
    };
    let step = |stream: &str| {
        json!({"stream": stream, "alarms": [{"alarm": "TIC101.HighHigh", "time": "2026-12-29T08:30:00Z",
            "action": "raised", "severity": 800, "source": "TIC101", "message": "Very high", "value": 412.5}]})
    };
    let (save, active) = ("/api/v1/alarms", "/api/v1/alarms/active");
    assert_eq!(post("writer", save, step("boiler01")).await.0, 200);
    assert_eq!(t.last(), (Method::POST, "/alarms".into(), step("boiler01")));
    let n = t.requests();
    let (s, v) = post("writer", save, step("secret")).await;
    assert_eq!((s, &v["errors"][0]), (403, &json!("no permission to write to event stream 'secret'")));
    assert_eq!(post("reader", save, step("boiler01")).await.0, 403);
    let hidden = json!([{"stream": "boiler01", "alarm": "a"}, {"stream": "secret", "alarm": "a"}]);
    assert_eq!(post("writer", save, hidden).await.0, 403);
    // Events are not taken for alarms.
    let (s, v) = post("writer", save, json!({"stream": "boiler01", "events": []})).await;
    assert_eq!(s, 400, "{v}");
    assert_eq!(post("writer", active, json!({})).await.1["alarms"], json!([]), "writing is not reading");
    let history = "/api/v1/alarms/history";
    let ask = |stream: &str| json!({"stream": stream, "alarm": "TIC101.HighHigh"});
    assert_eq!(post("reader", history, ask("secret")).await.0, 403);
    assert_eq!(post("reader", history, json!({"alarm": "x"})).await.0, 400);
    for path in [active, "/api/v1/alarms/query"] {
        assert_eq!(post("reader", path, json!({"filter": {"streams": ["secret"]}})).await.0, 403);
    }
    assert_eq!(t.requests(), n + 1, "only the list of streams was asked for");

    assert_eq!(post("reader", history, ask("boiler01")).await.0, 200);
    assert_eq!(t.last(), (Method::POST, "/alarms/history".into(), ask("boiler01")));
    for path in [active, "/api/v1/alarms/query"] {
        assert_eq!(post("reader", path, json!({})).await.0, 200);
        assert_eq!(t.last().2["filter"]["streams"], json!(["boiler01"]));
    }

    let q = json!({"start_absolute": 1_798_533_000_000_i64, "end_absolute": 1_798_533_000_000_i64,
        "metrics": [{"name": "events", "tags": {}}]});
    let (_, v) = post("admin", "/api/v1/datapoints/query", q).await;
    let tags = json!({"stream": ["boiler01"], "category": ["alarm"], "action": ["raised"],
        "source": ["TIC101"], "severity": ["800"]});
    assert_eq!(v["queries"][0]["results"][0]["tags"], tags, "{v}");

    let (s, v) = post("admin", active, json!({"old": true})).await;
    assert_eq!(s, 503);
    assert!(v["errors"][0].as_str().unwrap().contains("update it"), "{v}");
}

#[tokio::test]
async fn only_administrators_change_the_addon() {
    let t = start(&TOKEN).await;
    t.user("writer", "*", "read_write").await;
    let days = json!({"retention_days": 30});
    for (method, path, body) in [
        ("PUT", "/api/v1/events/streams/boiler01", days.clone()),
        ("POST", "/api/v1/events/addon", json!({})),
        ("DELETE", "/api/v1/events/addon", Value::Null),
    ] {
        assert_eq!(call(&t.app, "writer", method, path, body).await.0, 403, "{method} {path}");
    }
    assert_eq!(call(&t.app, "admin", "PUT", "/api/v1/events/streams/boiler01", days.clone()).await.0, 200);
    assert_eq!(t.last(), (Method::PUT, "/events/streams/boiler01".into(), days.clone()));
    for bad in ["..", "a%2Fb", "%2e%2e%2fstatus"] {
        let path = format!("/api/v1/events/streams/{bad}");
        assert_eq!(call(&t.app, "admin", "PUT", &path, days.clone()).await.0, 400, "{bad}");
    }
    let (s, v) = call(&t.app, "admin", "POST", "/api/v1/events/addon", json!({})).await;
    assert_eq!(s, 409, "{v}");

    let (_, v) = call(&t.app, "writer", "GET", "/api/v1/events/addon", Value::Null).await;
    assert_eq!(v["status"]["version"], "0.1.0");
    assert_eq!(v["cannot_install"], Value::Null, "only administrators see that");
    let (_, v) = call(&t.app, "admin", "GET", "/api/v1/events/addon", Value::Null).await;
    assert_eq!(v["cannot_install"], "no helper in tests");
}

#[tokio::test]
async fn says_when_the_addon_is_missing() {
    let gone = Events::new("http://127.0.0.1:1".into(), TOKEN.clone(), Err("".into()));
    for app in [app(None).await, app(Some(gone)).await] {
        for (method, path, body) in [
            ("POST", "/api/v1/events", json!([event(Some("a"))])),
            ("POST", "/api/v1/alarms", json!([{"stream": "a", "alarm": "x"}])),
            ("POST", "/api/v1/alarms/active", json!({})),
            ("POST", "/api/v1/events/query", json!({})),
            ("GET", "/api/v1/events/streams", Value::Null),
        ] {
            let (s, v) = call(&app, "admin", method, path, body).await;
            assert_eq!(s, 503, "senders keep their events: {v}");
            assert!(v["errors"][0].as_str().unwrap().contains("not installed"), "{v}");
        }
        assert_eq!(call(&app, "admin", "GET", "/api/v1/events/addon", Value::Null).await.1["status"], Value::Null);
    }
    // A wrong token is our problem, not a reason to ask the caller to sign in.
    let t = start("another token").await;
    let (s, v) = call(&t.app, "admin", "GET", "/api/v1/events/streams", Value::Null).await;
    assert_eq!(s, 503, "{v}");
}
