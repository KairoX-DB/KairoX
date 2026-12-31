//! `/mcp`: the protocol of both revisions, the tools, and that they reach
//! nothing the caller's credentials do not allow over REST.

use axum::{Router, body::Body, http::Request};
use base64::Engine;
use kairox_api::{Api, ApiOptions, Limits, router_with};
use kairox_auth::{AccessMode, Security};
use kairox_integration_tests::{post_json, send_full};
use kairox_storage::memory::MemoryStore;
use serde_json::{Value, json};
use std::sync::Arc;

const MODERN: &str = "2026-07-28";
/// 2026-12-01T10:00Z.
const TEN: i64 = 1_796_119_200_000;

struct T {
    app: Router,
    api: Arc<Api>,
    security: Arc<Security>,
}

fn start(mode: AccessMode) -> T {
    let security = Arc::new(Security::in_memory(mode));
    let api = Api::new(Arc::new(MemoryStore::new()), Limits::default());
    let opts = ApiOptions { security: security.clone(), secure_cookie: false, ui_dir: None, admin: true, jobs: None };
    T { app: router_with(api.clone(), opts), api, security }
}

/// Three tanks, three readings each in one hour (the example of the docs on
/// per-series and across-series aggregation).
async fn seeded() -> T {
    let t = start(AccessMode::Passwordless);
    let p = |v: [i64; 3]| json!([[TEN, v[0]], [TEN + 1_200_000, v[1]], [TEN + 2_400_000, v[2]]]);
    let data = json!([
        {"name": "tank.level", "tags": {"tank": "A", "area": "north"}, "datapoints": p([10, 20, 30])},
        {"name": "tank.level", "tags": {"tank": "B", "area": "north"}, "datapoints": p([25, 30, 35])},
        {"name": "tank.level", "tags": {"tank": "C", "area": "south"}, "datapoints": p([40, 50, 60])}
    ]);
    assert_eq!(post_json(&t.app, "/api/v1/datapoints", data).await.0, 204);
    t
}

fn request(headers: &[(&str, &str)], body: &Value) -> Request<Body> {
    let mut b = Request::post("/mcp").header("content-type", "application/json");
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    b.body(Body::from(body.to_string())).unwrap()
}

/// Call a tool as a client of an earlier revision: text and `isError`.
async fn tool_as(app: &Router, auth: &str, name: &str, args: Value) -> (String, bool) {
    let headers = [("authorization", auth)];
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let (s, _, r) = send_full(app, request(if auth.is_empty() { &[] } else { &headers }, &body)).await;
    assert_eq!(s, 200, "{r}");
    let text = r["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{r}")).to_string();
    (text, r["result"]["isError"].as_bool().unwrap())
}

async fn tool(t: &T, name: &str, args: Value) -> Value {
    let (text, failed) = tool_as(&t.app, "", name, args).await;
    assert!(!failed, "{text}");
    serde_json::from_str(&text).unwrap()
}

async fn refused(t: &T, name: &str, args: Value) -> String {
    let (text, failed) = tool_as(&t.app, "", name, args).await;
    assert!(failed, "{text}");
    text
}

fn hour() -> Value {
    json!({"metric": "tank.level", "start": "2026-12-01T10:00:00Z", "end": "2026-12-01T10:59:59Z"})
}

/// `base` with the fields of `more`.
fn plus(mut base: Value, more: Value) -> Value {
    base.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    base
}

#[tokio::test]
async fn clients_that_start_with_a_handshake() {
    let t = start(AccessMode::Passwordless);
    let init = |v: &str| json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": v, "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}});
    for (asked, given) in [("2025-06-18", "2025-06-18"), ("2024-11-05", "2025-11-25")] {
        let (s, h, r) = send_full(&t.app, request(&[], &init(asked))).await;
        assert_eq!((s, &r["result"]["protocolVersion"]), (200, &json!(given)));
        assert!(h.get("mcp-session-id").is_none());
        assert!(r["result"].get("resultType").is_none());
    }
    let done = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    assert_eq!(send_full(&t.app, request(&[("mcp-protocol-version", "2025-06-18")], &done)).await.0, 202);
    let ask = |m: &str| json!({"jsonrpc": "2.0", "id": "x", "method": m});
    let (s, _, r) = send_full(&t.app, request(&[], &ask("ping"))).await;
    assert_eq!((s, r), (200, json!({"jsonrpc": "2.0", "id": "x", "result": {}})));
    let (s, _, r) = send_full(&t.app, request(&[], &ask("resources/list"))).await;
    assert_eq!((s, &r["error"]["code"]), (200, &json!(-32601)));

    let (_, _, r) = send_full(&t.app, request(&[], &ask("tools/list"))).await;
    let tools = r["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 11);
    for tool in tools {
        assert_eq!(tool["annotations"]["readOnlyHint"], true, "{tool}");
        assert!(tool["description"].as_str().unwrap().len() > 40);
        let props = tool["inputSchema"]["properties"].as_object().unwrap();
        for k in tool["inputSchema"]["required"].as_array().unwrap() {
            assert!(props.contains_key(k.as_str().unwrap()), "{tool}");
        }
    }
}

#[tokio::test]
async fn clients_without_a_handshake() {
    let t = seeded().await;
    let meta = |v: &str| json!({"io.modelcontextprotocol/protocolVersion": v, "io.modelcontextprotocol/clientCapabilities": {}});
    let ask = |m: &str| json!({"jsonrpc": "2.0", "id": 1, "method": m, "params": {"_meta": meta(MODERN)}});
    let headers = [("mcp-protocol-version", MODERN), ("mcp-method", "server/discover")];
    let (s, _, r) = send_full(&t.app, request(&headers, &ask("server/discover"))).await;
    assert_eq!(s, 200, "{r}");
    let d = &r["result"];
    assert_eq!(d["supportedVersions"][0], MODERN);
    assert_eq!((&d["resultType"], &d["cacheScope"]), (&json!("complete"), &json!("public")));
    assert_eq!(d["_meta"]["io.modelcontextprotocol/serverInfo"]["name"], "kairox");

    let headers = [("mcp-protocol-version", MODERN), ("mcp-method", "tools/call"), ("mcp-name", "list_metrics")];
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "list_metrics", "_meta": meta(MODERN)}});
    let (s, _, r) = send_full(&t.app, request(&headers, &call)).await;
    assert_eq!((s, &r["result"]["resultType"]), (200, &json!("complete")), "{r}");

    // What the revision says a server must refuse, and how.
    let no_meta = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    let old = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {"_meta": meta("1900-01-01")}});
    type Case<'a> = (&'a [(&'a str, &'a str)], &'a Value, u16, i64);
    let refused: [Case; 6] = [
        (&headers[..1], &no_meta, 400, -32602),
        (&headers[1..], &call, 400, -32020),
        (&headers[..2], &call, 400, -32020),
        (&[headers[0], headers[1], ("mcp-name", "run_query")], &call, 400, -32020),
        (&[("mcp-protocol-version", "1900-01-01")], &old, 400, -32022),
        (&[headers[0], ("mcp-method", "resources/list")], &ask("resources/list"), 404, -32601),
    ];
    for (h, body, status, code) in refused {
        let (s, _, r) = send_full(&t.app, request(h, body)).await;
        assert_eq!((s, &r["error"]["code"]), (status, &json!(code)), "{h:?} {body}: {r}");
        assert_eq!(r["id"], 1);
    }
}

#[tokio::test]
async fn malformed_requests() {
    let t = start(AccessMode::Passwordless);
    let raw = |b: &'static str| Request::post("/mcp").body(Body::from(b)).unwrap();
    for (body, code) in
        [("{", -32700), ("[]", -32600), ("{\"id\":1}", -32600), ("{\"id\":null,\"method\":\"ping\"}", -32600)]
    {
        let (s, _, r) = send_full(&t.app, raw(body)).await;
        assert_eq!((s, &r["error"]["code"]), (400, &json!(code)), "{body}");
    }
    let unknown = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "drop_metric"}});
    assert_eq!(send_full(&t.app, request(&[], &unknown)).await.2["error"]["code"], -32602);
    let get = Request::get("/mcp").body(Body::empty()).unwrap();
    assert_eq!(send_full(&t.app, get).await.0, 405, "no stream to listen on");
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    let page = [("origin", "http://evil.example"), ("host", "evil.example")];
    assert_eq!(send_full(&t.app, request(&page, &ping)).await.0, 403);
    t.api.set_mcp_enabled(false);
    assert_eq!(send_full(&t.app, request(&[], &ping)).await.0, 404);
}

#[tokio::test]
async fn finding_metrics() {
    let t = seeded().await;
    assert_eq!(tool(&t, "list_metrics", json!({})).await, json!({"found": 1, "metrics": ["tank.level"]}));
    assert_eq!(tool(&t, "list_metrics", json!({"search": "LEVEL"})).await["found"], 1);
    let r = tool(&t, "list_metrics", json!({"search": "pressure"})).await;
    assert!(r["note"].as_str().unwrap().contains("there are 1 metrics"), "{r}");

    let asset = json!({"name": "Farm", "level": "site", "description": "Tank farm", "bindings": [
        {"name": "level", "metric": "tank.level", "tags": {"tank": "A"}, "unit": "%"}]});
    let (s, r) = post_json(&t.app, "/api/v1/assets", asset).await;
    assert_eq!(s, 201, "{r}");
    let r = tool(&t, "describe_metric", json!({"metric": "tank.level", "lookback": "20y"})).await;
    assert_eq!(r["tags"], json!({"tank": ["A", "B", "C"], "area": ["north", "south"]}));
    let m = &r["measures"][0];
    assert_eq!((&m["unit"], &m["tags"]), (&json!("%"), &json!({"tank": "A"})), "{r}");
    assert_eq!(m["equipment_description"], "Tank farm");
    let r = tool(&t, "describe_metric", json!({"metric": "tank level"})).await;
    assert!(r["note"].as_str().unwrap().contains("no metric 'tank level'"), "{r}");
    let r = tool(&t, "list_assets", json!({"search": "tank farm"})).await;
    assert_eq!(r["assets"][0]["measurements"][0]["metric"], "tank.level", "{r}");
}

#[tokio::test]
async fn querying() {
    let t = seeded().await;
    // Same numbers as over REST and in the docs.
    let value = async |more: Value| {
        let r = tool(&t, "query_metric", plus(hour(), more)).await;
        r["lines"].as_array().unwrap().iter().map(|l| l["values"][0][1].as_f64().unwrap()).collect::<Vec<_>>()
    };
    let one = |a: &str| json!({"aggregator": a, "every": "1h"});
    assert_eq!(value(one("avg")).await, [100.0 / 3.0]);
    assert_eq!(value(one("max")).await, [60.0]);
    assert_eq!(value(one("count")).await, [9.0]);
    assert_eq!(value(plus(one("avg"), json!({"combine_series": "sum"}))).await, [100.0]);
    assert_eq!(value(plus(one("sum"), json!({"combine_series": "pool"}))).await, [300.0]);
    assert_eq!(value(plus(one("avg"), json!({"group_by": ["tank"]}))).await, [20.0, 30.0, 50.0]);
    assert_eq!(value(plus(one("avg"), json!({"tags": {"tank": ["B", "C"]}}))).await, [40.0]);
    assert_eq!(value(json!({"aggregator": "last", "every": "all", "tags": {"tank": "C"}})).await, [60.0]);
    assert_eq!(
        value(json!({"aggregator": "percentile", "percentile": 0.5, "every": "all", "tags": {"tank": "C"}}))
            .await
            .len(),
        1
    );

    // One value for the whole range, stamped with its start.
    let r = tool(&t, "query_metric", plus(hour(), json!({"every": "all", "time_zone": "Asia/Kolkata"}))).await;
    assert_eq!(r["lines"][0]["values"][0][0], "2026-12-01T15:30:00+05:30", "{r}");
    assert_eq!((&r["lines"][0]["points"], &r["lines"][0]["values"][0][1]), (&json!(1), &json!(100.0 / 3.0)));
    let r = tool(&t, "query_metric", plus(hour(), json!({"aggregator": "last", "every": "all"}))).await;
    assert_eq!(r["lines"][0]["values"], json!([["2026-12-01T10:40:00+00:00", 60]]), "the reading's own time");
    // Days start at midnight in the time zone.
    let day = json!({"start": "2026-12-01", "end": "2026-12-02", "every": "1d", "time_zone": "Asia/Kolkata"});
    let r = tool(&t, "query_metric", plus(hour(), day)).await;
    assert_eq!(r["lines"][0]["values"][0][0], "2026-12-01T00:00:00+05:30", "{r}");
    // Slots picked by the server.
    let r = tool(&t, "query_metric", hour()).await;
    assert_eq!(r["every"], "30s", "{r}");
    assert_eq!(r["lines"][0]["max"][0], "2026-12-01T10:40:00+00:00");

    let r = tool(&t, "query_metric", plus(hour(), json!({"aggregator": "raw", "max_points": 2, "newest_first": true})))
        .await;
    assert_eq!(r["lines"][0]["values"].as_array().unwrap().len(), 2);
    assert_eq!(r["lines"][0]["values"][0][0], "2026-12-01T10:40:00+00:00");
    assert!(r["truncated"].as_str().unwrap().starts_with("2 of 9 values"), "{r}");

    let r = tool(&t, "query_metric", json!({"metric": "tank.level", "start": "2020-01-01", "end": "2020-01-02"})).await;
    assert!(r["note"].as_str().unwrap().contains("no data for this time range"), "{r}");

    for (args, why) in [
        (json!({"every": "1s"}), "every=10s"),
        (json!({"every": "1 fortnight"}), "15m"),
        (json!({"start": "last week"}), "now-24h"),
        (json!({"end": "2026-11-01"}), "before start"),
        (json!({"aggregator": "median"}), "median"),
        (json!({"aggregator": "raw", "every": "1h"}), "no slots"),
        (json!({"interval": "1h"}), "interval"),
    ] {
        let e = refused(&t, "query_metric", plus(hour(), args)).await;
        assert!(e.contains(why), "{why}: {e}");
    }
}

/// Numbers, text, true/false and arrays in one metric: nothing an assistant
/// is told may hide that, and an array may not flood the answer.
#[tokio::test]
async fn metrics_of_several_types() {
    let t = start(AccessMode::Passwordless);
    let wave: Vec<i64> = (0..1000).collect();
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as i64;
    let data = json!([
        {"name": "pump", "tags": {"p": "1"}, "datapoints": [[now - 5000, 10], [now - 4000, "ERROR"], [now - 3000, 11], [now - 2000, wave]]},
        {"name": "pump", "tags": {"p": "2"}, "datapoints": [[now - 5000, "OK"], [now - 4000, "ERROR"]]},
        {"name": "state", "tags": {"p": "1"}, "datapoints": [[now - 5000, "RUNNING"]]},
        {"name": "old", "tags": {"p": "1"}, "datapoints": [[now - 7_200_000, true]]}
    ]);
    assert_eq!(post_json(&t.app, "/api/v1/datapoints", data).await.0, 204);
    // Only an administrator sets one; every reader sees it.
    t.api.type_locks().store_lock("meter", kairox_core::DataType::Number).await.unwrap();
    let (_, r) = post_json(
        &t.app,
        "/api/v1/datapoints",
        json!([{"name": "meter", "tags": {"p": "1"}, "datapoints": [[now, 1]]}]),
    )
    .await;
    assert_eq!(r, Value::Null);

    let r = tool(&t, "list_metrics", json!({})).await;
    assert_eq!((&r["found"], &r["locked_to_type"]), (&json!(4), &json!({"meter": "number"})));
    assert!(tool(&t, "list_metrics", json!({"search": "pump"})).await.get("locked_to_type").is_none());
    let about = async |m: &str| tool(&t, "describe_metric", json!({"metric": m})).await;
    let r = about("pump").await;
    assert_eq!(r["data_types"], json!({"found": ["array", "number", "string"], "in_the_last": "1h"}));
    assert!(r.get("locked_to_type").is_none());
    assert_eq!(about("meter").await["locked_to_type"], "number");
    assert_eq!(about("old").await["data_types"], json!({"found": ["bool"], "in_the_last": "24h"}));

    let q = async |m: &str, more: Value| {
        tool(&t, "query_metric", plus(json!({"metric": m, "start": "now-1h", "every": "all"}), more)).await
    };
    let r = q("pump", json!({})).await;
    assert_eq!((&r["lines"][0]["values"][0][1], &r["lines"][1]), (&json!(10.5), &Value::Null), "{r}");
    let r = q("pump", json!({"aggregator": "count"})).await;
    let counts: Vec<_> =
        r["lines"].as_array().unwrap().iter().map(|l| (&l["counted_type"], l["values"][0][1].as_f64())).collect();
    assert_eq!(counts, [(&json!("number"), Some(2.0)), (&json!("string"), Some(3.0))], "{r}");
    let r = q("pump", json!({"aggregator": "count", "group_by": ["p"]})).await;
    let counts: Vec<_> = r["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| (&l["group"]["p"], &l["counted_type"], l["values"][0][1].as_f64()))
        .collect();
    let (one, two) = (json!("1"), json!("2"));
    assert_eq!(
        counts,
        [(&one, &json!("number"), Some(2.0)), (&one, &json!("string"), Some(1.0)), (&two, &json!("string"), Some(2.0))],
        "{r}"
    );
    let r = q("state", json!({})).await;
    assert!(r["note"].as_str().unwrap().contains("use last, count or raw"), "{r}");
    assert_eq!(q("state", json!({"aggregator": "last"})).await["lines"][0]["values"][0][1], "RUNNING");

    let r = tool(&t, "query_metric", json!({"metric": "pump", "aggregator": "raw", "max_points": 100})).await;
    let types: Vec<_> = r["lines"].as_array().unwrap().iter().map(|l| &l["type"]).collect();
    assert_eq!(types, ["number", "string", "array"]);
    assert_eq!(r["lines"][2]["values"][0][1].as_array().unwrap().len(), 96, "95 numbers and how many more");
    assert!(r["truncated"].as_str().unwrap().starts_with("100 of 1005 values"), "{r}");
    let r = tool(&t, "latest_values", json!({"metric": "pump"})).await;
    assert_eq!(r["series"][0]["value"][50], "... and 950 more", "{r}");
    assert_eq!(r["series"][1]["value"], "ERROR");
}

#[tokio::test]
async fn latest_values_and_notes() {
    let t = seeded().await;
    let r = tool(&t, "latest_values", json!({"metric": "tank.level", "lookback": "20y"})).await;
    let rows = r["series"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows.iter().find(|x| x["tags"]["tank"] == "C").unwrap(),
        &json!({"tags": {"tank": "C", "area": "south"}, "time": "2026-12-01T10:40:00+00:00", "value": 60, "quality": "good"})
    );
    let r = tool(&t, "latest_values", json!({"metric": "tank.level", "lookback": "20y", "tags": {"tank": "A"}})).await;
    assert_eq!(r["series"].as_array().unwrap().len(), 1);

    let note = json!({"metric": "tank.level", "start": TEN, "text": "Valve replaced"});
    assert_eq!(post_json(&t.app, "/api/v1/annotations", note).await.0, 201);
    let r = tool(&t, "list_annotations", json!({"start": "2026-12-01", "end": "2026-12-02"})).await;
    assert_eq!(r["annotations"][0]["text"], "Valve replaced");
    assert_eq!(r["annotations"][0]["start"], "2026-12-01T10:00:00+00:00");
}

#[tokio::test]
async fn full_queries_only_read() {
    let t = seeded().await;
    let query = |aggs: Value| json!({"query": {"start_absolute": TEN, "end_absolute": TEN + 3_599_999, "metrics": [{"name": "tank.level", "tags": {"tank": "A"}, "aggregators": aggs}]}});
    let r = tool(&t, "run_query", query(json!([{"name": "diff"}]))).await;
    assert_eq!(
        r["lines"][0]["values"],
        json!([["2026-12-01T10:20:00+00:00", 10.0], ["2026-12-01T10:40:00+00:00", 10.0]])
    );
    let e = refused(&t, "run_query", query(json!([{"name": "save_as", "metric_name": "copy"}]))).await;
    assert!(e.contains("only read"), "{e}");
    assert_eq!(tool(&t, "list_metrics", json!({})).await["metrics"], json!(["tank.level"]));
    let r = tool(&t, "list_aggregators", json!({})).await;
    assert!(r["aggregators"].as_array().unwrap().iter().any(|a| a["name"] == "rate"), "{r}");
}

/// The tools go through the same checks as REST, with the same key.
#[tokio::test]
async fn keys_limit_what_an_assistant_sees() {
    let t = start(AccessMode::Authenticated);
    let password = kairox_auth::security::random_id();
    t.security.setup(&t.security.setup_token().unwrap(), &password).await.unwrap();
    let admin = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("admin:{password}")));
    let rest = async |path: &str, body: Value| {
        let req = Request::post(path).header("authorization", &admin).body(Body::from(body.to_string())).unwrap();
        let (s, _, r) = send_full(&t.app, req).await;
        assert!(s < 300, "{path}: {r}");
        r
    };
    for m in ["plant1.temp", "plant2.temp"] {
        rest("/api/v1/datapoints", json!([{"name": m, "tags": {"h": "a"}, "datapoints": [[TEN, 1]]}])).await;
    }
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    assert_eq!(send_full(&t.app, request(&[], &ping)).await.0, 401);
    assert_eq!(send_full(&t.app, request(&[("authorization", "Bearer kx_wrong")], &ping)).await.0, 401);

    let key = async |permission: &str| {
        let r = rest("/api/v1/apikeys", json!({"name": permission, "permission": permission, "metrics": ["plant1.*"]}))
            .await;
        format!("Bearer {}", r["secret"].as_str().unwrap_or_else(|| panic!("{r}")))
    };
    let read = key("read").await;
    let (r, _) = tool_as(&t.app, &read, "list_metrics", json!({})).await;
    assert_eq!(serde_json::from_str::<Value>(&r).unwrap()["metrics"], json!(["plant1.temp"]));
    let q = |m: &str| json!({"metric": m, "start": "2026-12-01", "end": "2026-12-02"});
    assert!(!tool_as(&t.app, &read, "query_metric", q("plant1.temp")).await.1);
    for (name, args) in [
        ("query_metric", q("plant2.temp")),
        ("latest_values", json!({"metric": "plant2.temp", "lookback": "20y"})),
        ("describe_metric", json!({"metric": "plant2.temp", "lookback": "20y"})),
        ("list_annotations", json!({"metric": "plant2.temp"})),
        ("run_query", json!({"query": {"start_absolute": 0, "metrics": [{"name": "plant2.temp"}]}})),
    ] {
        let (text, failed) = tool_as(&t.app, &read, name, args).await;
        assert!(failed && text.contains("403"), "{name}: {text}");
    }
    let write = key("write").await;
    assert_eq!(send_full(&t.app, request(&[("authorization", &write)], &ping)).await.0, 403);
}

/// KairoX's own records and names in other records stay protected, and a
/// call that came through a proxy is not taken for a local one.
#[tokio::test]
async fn tools_follow_the_access_rules_in_mixed_mode() {
    use axum::extract::ConnectInfo;
    let t = start(AccessMode::Mixed);
    let password = kairox_auth::security::random_id();
    t.security.setup(&t.security.setup_token().unwrap(), &password).await.unwrap();
    let admin = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("admin:{password}")));
    let rest = async |path: &str, body: Value| {
        let req = Request::post(path).header("authorization", &admin).body(Body::from(body.to_string())).unwrap();
        let (s, _, r) = send_full(&t.app, req).await;
        assert!(s < 300, "{path}: {r}");
    };
    for m in ["secret.m", "pub.m"] {
        rest("/api/v1/datapoints", json!([{"name": m, "tags": {"h": "a"}, "datapoints": [[TEN, 1]]}])).await;
    }
    rest("/api/v1/groups", json!({"name": "few"})).await;
    let rule = json!({"subject": {"kind": "group", "name": "few"}, "pattern": "secret.*", "permission": "read"});
    rest("/api/v1/acl", rule).await;
    rest("/api/v1/annotations", json!({"metric": "secret.m", "start": TEN, "text": "secret note"})).await;
    let bind = |m: &str| json!({"name": m, "metric": m});
    let asset = json!({"name": "Plant", "level": "enterprise", "bindings": [bind("secret.m"), bind("pub.m")]});
    rest("/api/v1/assets", asset).await;

    for (name, args) in [
        ("list_metrics", json!({})),
        ("list_assets", json!({})),
        ("list_annotations", json!({"start": "2026-12-01", "end": "2026-12-02"})),
    ] {
        let (text, _) = tool_as(&t.app, "", name, args).await;
        assert!(!text.contains("secret"), "{name}: {text}");
    }
    let own = json!({"query": {"start_absolute": 0, "metrics": [{"name": "_kairox.annotations"}]}});
    let (text, failed) = tool_as(&t.app, "", "run_query", own.clone()).await;
    assert!(failed && text.contains("401"), "{text}");

    // The same call through a proxy on this server: the audit log says so.
    let body =
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "run_query", "arguments": own}});
    let headers = [("x-forwarded-for", "10.1.2.3"), ("authorization", "Bearer kx_wrong")];
    let mut req = request(&headers[..1], &body);
    req.extensions_mut().insert(ConnectInfo("127.0.0.1:5000".parse::<std::net::SocketAddr>().unwrap()));
    let (s, h, r) = send_full(&t.app, req).await;
    assert_eq!((s, &r["result"]["isError"]), (200, &json!(true)));
    assert_eq!(h["cache-control"], "no-store");
    let all =
        kairox_auth::audit::AuditQuery { from: 0, to: i64::MAX, limit: 100, actor: None, action: None, outcome: None };
    let events = t.security.audit_events(&all).await.unwrap();
    let denied: Vec<_> = events.iter().filter(|e| e.target.contains("datapoints/query")).collect();
    assert!(denied.iter().any(|e| e.source == "127.0.0.1 (proxy)"), "{denied:?}");

    // Credentials are checked before any tool runs, and web pages of other sites are refused.
    assert_eq!(send_full(&t.app, request(&headers, &body)).await.0, 401);
    let page = [("origin", "https://evil.example"), ("host", "kairox:8080")];
    assert_eq!(send_full(&t.app, request(&page, &body)).await.0, 403);
}
