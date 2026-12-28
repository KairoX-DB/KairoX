//! Users, groups, per-metric ACL rules, key metric scopes and the audit log
//! over the REST API.

use axum::{Router, body::Body, http::Request};
use base64::Engine;
use kairox_api::{Api, ApiOptions, Limits, router_with};
use kairox_auth::{AccessMode, Security};
use kairox_integration_tests::send_full;
use kairox_storage::memory::MemoryStore;
use serde_json::{Value, json};
use std::sync::Arc;

const ADMIN_PW: &str = "correct horse battery";
const USER_PW: &str = "operators password";

struct T {
    app: Router,
    admin: String,
}

impl T {
    async fn new(mode: AccessMode) -> T {
        let security = Arc::new(Security::in_memory(mode));
        let opts =
            ApiOptions { security: security.clone(), secure_cookie: false, ui_dir: None, admin: true, jobs: None };
        let app = router_with(Api::new(Arc::new(MemoryStore::new()), Limits::default()), opts);
        security.setup(&security.setup_token().unwrap(), ADMIN_PW).await.unwrap();
        T { app, admin: basic("admin", ADMIN_PW) }
    }

    async fn call(&self, method: &str, path: &str, auth: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let mut b = Request::builder().method(method).uri(path);
        if let Some(a) = auth {
            b = b.header("authorization", a);
        }
        let req = match body {
            Some(v) => b.header("content-type", "application/json").body(Body::from(v.to_string())),
            None => b.body(Body::empty()),
        }
        .unwrap();
        let (s, _, v) = send_full(&self.app, req).await;
        (s, v)
    }

    async fn admin(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let a = self.admin.clone();
        self.call(method, path, Some(&a), body).await
    }
}

fn basic(u: &str, p: &str) -> String {
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{u}:{p}")))
}

fn points(metric: &str) -> Value {
    json!([{"name": metric, "tags": {"h": "a"}, "datapoints": [[1000, 1]]}])
}

fn query(metric: &str) -> Value {
    json!({"start_absolute": 0, "metrics": [{"name": metric}]})
}

#[tokio::test]
async fn users_groups_and_rules_in_authenticated_mode() {
    let t = T::new(AccessMode::Authenticated).await;
    for m in ["plant1.temp", "plant1.setpoint", "plant2.temp"] {
        assert_eq!(t.admin("POST", "/api/v1/datapoints", Some(points(m))).await.0, 204);
    }

    // Groups and users.
    let (s, _) = t.admin("POST", "/api/v1/groups", Some(json!({"name": "operators", "description": "Line 1"}))).await;
    assert_eq!(s, 201);
    let (s, e) = t.admin("POST", "/api/v1/users", Some(json!({"name": "Bob", "password": USER_PW}))).await;
    assert_eq!(s, 400, "{e}");
    let body = json!({"name": "bob", "password": USER_PW, "groups": ["operators"]});
    let (s, u) = t.admin("POST", "/api/v1/users", Some(body)).await;
    assert_eq!(s, 201);
    assert!(u.get("hash").is_none(), "never the hash");
    let (_, list) = t.admin("GET", "/api/v1/groups", None).await;
    assert_eq!(list["groups"][0]["members"], json!(["bob"]));

    let bob = basic("bob", USER_PW);
    let (_, st) = t.call("GET", "/api/v1/auth/status", Some(&bob), None).await;
    assert_eq!(
        st["principal"],
        json!({"kind": "user", "name": "bob", "admin": false, "groups": ["operators"], "full_name": "bob"})
    );
    assert_eq!(t.call("GET", "/api/v1/users", Some(&bob), None).await.0, 403, "not an administrator");

    // Nothing granted yet.
    assert_eq!(t.call("POST", "/api/v1/datapoints/query", Some(&bob), Some(query("plant1.temp"))).await.0, 403);
    let (_, names) = t.call("GET", "/api/v1/metricnames", Some(&bob), None).await;
    assert_eq!(names["results"], json!([]));

    // Rules: the group reads plant1.*, bob writes the set point.
    let rule = json!({"subject": {"kind": "group", "name": "operators"}, "pattern": "plant1.*", "permission": "read"});
    let (s, r1) = t.admin("POST", "/api/v1/acl", Some(rule)).await;
    assert_eq!(s, 201);
    let rule =
        json!({"subject": {"kind": "user", "name": "bob"}, "pattern": "plant1.setpoint", "permission": "read_write"});
    assert_eq!(t.admin("POST", "/api/v1/acl", Some(rule)).await.0, 201);
    let bad = json!({"subject": {"kind": "group", "name": "nobody"}, "pattern": "x", "permission": "read"});
    assert_eq!(t.admin("POST", "/api/v1/acl", Some(bad)).await.0, 400);

    let (s, q) = t.call("POST", "/api/v1/datapoints/query", Some(&bob), Some(query("plant1.temp"))).await;
    assert_eq!(s, 200);
    assert_eq!(q["queries"][0]["sample_size"], 1);
    let (s, e) = t.call("POST", "/api/v1/datapoints/query", Some(&bob), Some(query("plant2.temp"))).await;
    assert_eq!(s, 403);
    assert!(e["errors"][0].as_str().unwrap().contains("plant2.temp"), "{e}");
    let (_, names) = t.call("GET", "/api/v1/metricnames", Some(&bob), None).await;
    assert_eq!(names["results"], json!(["plant1.setpoint", "plant1.temp"]));
    assert_eq!(t.call("POST", "/api/v1/datapoints", Some(&bob), Some(points("plant1.setpoint"))).await.0, 204);
    assert_eq!(t.call("POST", "/api/v1/datapoints", Some(&bob), Some(points("plant1.temp"))).await.0, 403);
    // A batch with one refused metric is refused whole.
    let mixed = json!([
        {"name": "plant1.setpoint", "datapoints": [[2000, 2]], "tags": {"h": "a"}},
        {"name": "plant2.temp", "datapoints": [[2000, 2]], "tags": {"h": "a"}}
    ]);
    assert_eq!(t.call("POST", "/api/v1/datapoints", Some(&bob), Some(mixed)).await.0, 403);
    assert_eq!(t.call("DELETE", "/api/v1/metric/plant1.temp", Some(&bob), None).await.0, 403);
    // save_as into a metric bob may not write.
    let save = json!({"start_absolute": 0, "metrics": [{"name": "plant1.temp", "aggregators": [
        {"name": "save_as", "metric_name": "plant1.temp.copy"}]}]});
    assert_eq!(t.call("POST", "/api/v1/datapoints/query", Some(&bob), Some(save)).await.0, 403);

    // The access check explains it.
    let (s, c) = t
        .admin(
            "POST",
            "/api/v1/acl/check",
            Some(json!({"subject": {"kind": "user", "name": "bob"}, "metric": "plant1.temp"})),
        )
        .await;
    assert_eq!(s, 200);
    assert_eq!((c["read"].clone(), c["write"].clone()), (json!(true), json!(false)));
    assert!(c["reason"].as_str().unwrap().contains("group operators"), "{c}");

    // Deleting the rule takes the access away; bob can change his password.
    let id = r1["id"].as_str().unwrap();
    assert_eq!(t.admin("DELETE", &format!("/api/v1/acl/{id}"), None).await.0, 204);
    assert_eq!(t.call("POST", "/api/v1/datapoints/query", Some(&bob), Some(query("plant1.temp"))).await.0, 403);
    let body = json!({"current": USER_PW, "new": "a new long password"});
    assert_eq!(t.call("POST", "/api/v1/auth/password", Some(&bob), Some(body)).await.0, 204);
    assert_eq!(t.call("GET", "/api/v1/metricnames", Some(&bob), None).await.0, 401, "old password");
    let bob = basic("bob", "a new long password");

    // Disable, make administrator, delete.
    assert_eq!(t.admin("PUT", "/api/v1/users/bob", Some(json!({"disabled": true}))).await.0, 200);
    assert_eq!(t.call("GET", "/api/v1/metricnames", Some(&bob), None).await.0, 401);
    let (s, u) = t.admin("PUT", "/api/v1/users/bob", Some(json!({"disabled": false, "admin": true}))).await;
    assert_eq!((s, u["admin"].clone()), (200, json!(true)));
    assert_eq!(t.call("GET", "/api/v1/users", Some(&bob), None).await.0, 200, "administrator now");
    assert_eq!(t.admin("DELETE", "/api/v1/users/bob", None).await.0, 204);
    assert_eq!(t.admin("DELETE", "/api/v1/users/bob", None).await.0, 404);
    assert_eq!(t.call("GET", "/api/v1/metricnames", Some(&bob), None).await.0, 401);

    // The audit log saw it all, newest first.
    let (s, a) = t.admin("GET", "/api/v1/audit?limit=500", None).await;
    assert_eq!(s, 200);
    let actions: Vec<&str> = a["events"].as_array().unwrap().iter().map(|e| e["action"].as_str().unwrap()).collect();
    for want in
        ["group.create", "user.create", "acl.create", "acl.delete", "user.update", "user.delete", "auth.password"]
    {
        assert!(actions.contains(&want), "{want} missing from {actions:?}");
    }
    assert!(actions.contains(&"access.denied"), "{actions:?}");
    let created = a["events"].as_array().unwrap().iter().find(|e| e["action"] == "user.create").unwrap();
    assert_eq!(created["actor"], "admin");
    assert_eq!(created["target"], "bob");
    let (_, only) = t.admin("GET", "/api/v1/audit?action=acl.&outcome=ok", None).await;
    assert_eq!(only["events"].as_array().unwrap().len(), 3, "two rules created, one deleted");
}

#[tokio::test]
async fn mixed_mode_protects_named_metrics_only() {
    let t = T::new(AccessMode::Mixed).await;
    assert_eq!(t.call("POST", "/api/v1/datapoints", None, Some(points("billing.total"))).await.0, 204, "no rules yet");
    t.admin("POST", "/api/v1/groups", Some(json!({"name": "finance"}))).await;
    t.admin("POST", "/api/v1/users", Some(json!({"name": "eve", "password": USER_PW, "groups": ["finance"]}))).await;
    let rule =
        json!({"subject": {"kind": "group", "name": "finance"}, "pattern": "billing.*", "permission": "read_write"});
    assert_eq!(t.admin("POST", "/api/v1/acl", Some(rule)).await.0, 201);

    assert_eq!(t.call("POST", "/api/v1/datapoints", None, Some(points("cpu.load"))).await.0, 204);
    assert_eq!(t.call("POST", "/api/v1/datapoints", None, Some(points("billing.total"))).await.0, 401);
    assert_eq!(t.call("POST", "/api/v1/datapoints/query", None, Some(query("billing.total"))).await.0, 401);
    let (_, names) = t.call("GET", "/api/v1/metricnames", None, None).await;
    assert_eq!(names["results"], json!(["cpu.load"]), "protected names are hidden");
    let eve = basic("eve", USER_PW);
    assert_eq!(t.call("POST", "/api/v1/datapoints/query", Some(&eve), Some(query("billing.total"))).await.0, 200);
    assert_eq!(t.call("POST", "/api/v1/datapoints", Some(&eve), Some(points("cpu.load"))).await.0, 204);
}

/// Names in a path are checked as the router decodes them.
#[tokio::test]
async fn encoded_names_do_not_open_kairox_records() {
    for mode in [AccessMode::Authenticated, AccessMode::Passwordless] {
        let t = T::new(mode).await;
        t.admin("POST", "/api/v1/users", Some(json!({"name": "ann", "password": USER_PW}))).await;
        let rule = json!({"subject": {"kind": "user", "name": "ann"}, "pattern": "pub.*", "permission": "read"});
        assert_eq!(t.admin("POST", "/api/v1/acl", Some(rule)).await.0, 201);
        let ann = basic("ann", USER_PW);
        for (who, refused) in [(Some(ann.as_str()), 403), (None, 401)] {
            for service in ["_rollups", "%5Frollups", "%5falerts", "_%72ollups"] {
                let path = format!("/api/v1/metadata/{service}/k/n");
                for method in ["POST", "DELETE"] {
                    let (s, v) = t.call(method, &path, who, Some(json!({}))).await;
                    assert_eq!(s, refused, "{mode:?} {method} {path}: {v}");
                }
            }
            for metric in ["_kairox.corrections", "%5Fkairox.corrections", "_kairox%2Ecorrections"] {
                let (s, v) = t.call("DELETE", &format!("/api/v1/metric/{metric}"), who, None).await;
                assert_eq!(s, refused, "{mode:?} {metric}: {v}");
            }
        }
        // Administrators still can, and other services stay open to users.
        assert_eq!(t.admin("POST", "/api/v1/metadata/%5Frollups/k/n", Some(json!({}))).await.0, 204);
        assert_eq!(t.admin("DELETE", "/api/v1/metadata/_rollups/k/n", None).await.0, 204);
        assert_eq!(t.call("POST", "/api/v1/metadata/my%5Fapp/k/n", Some(&ann), Some(json!({}))).await.0, 204);
    }
}

/// Without a sign-in there is no cookie to steal, but a web page could still
/// use the browser of someone who can reach the server.
#[tokio::test]
async fn open_data_is_not_changed_by_other_web_sites() {
    let t = T::new(AccessMode::Passwordless).await;
    let send = async |method: &str, path: &str, headers: &[(&str, &str)], body: Value| {
        let mut b = Request::builder().method(method).uri(path).header("host", "historian.example:8080");
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        // What a page can send to another site without asking first.
        let r = b.header("content-type", "text/plain").body(Body::from(body.to_string())).unwrap();
        let (s, _, v) = send_full(&t.app, r).await;
        (s, v)
    };
    let save = json!({"start_absolute": 0, "metrics": [{"name": "m", "aggregators": [{"name": "save_as", "metric_name": "copy"}]}]});
    // Clients that are not web pages, and this server's own pages.
    assert_eq!(send("POST", "/api/v1/datapoints", &[], points("m")).await.0, 204);
    let own = [("origin", "http://historian.example:8080")];
    assert_eq!(send("POST", "/api/v1/datapoints", &own, points("m")).await.0, 204);
    for from in [("origin", "https://evil.example"), ("origin", "null"), ("referer", "https://evil.example/x")] {
        let (s, v) = send("POST", "/api/v1/datapoints", &[from], points("planted")).await;
        assert_eq!(s, 403, "{from:?}: {v}");
        assert_eq!(send("DELETE", "/api/v1/metric/m", &[from], json!({})).await.0, 403);
        assert_eq!(send("POST", "/api/v1/datapoints/delete", &[from], query("m")).await.0, 403);
        assert_eq!(send("POST", "/api/v1/metadata/app/k/n", &[from], json!({})).await.0, 403);
        // Queries are reads, unless they save their result.
        assert_eq!(send("POST", "/api/v1/datapoints/query", &[from], query("m")).await.0, 200);
        assert_eq!(send("POST", "/api/v1/datapoints/query", &[from], save.clone()).await.0, 403);
    }
    let (_, names) = t.call("GET", "/api/v1/metricnames", None, None).await;
    assert_eq!(names["results"], json!(["m"]), "nothing planted, saved or deleted");
    assert_eq!(send("POST", "/api/v1/datapoints/query", &own, save).await.0, 200);
}

#[tokio::test]
async fn api_key_limited_to_metric_patterns() {
    let t = T::new(AccessMode::Authenticated).await;
    let body = json!({"name": "line 1 collector", "permission": "write", "metrics": ["plant1.line1.*"]});
    let (s, k) = t.admin("POST", "/api/v1/apikeys", Some(body)).await;
    assert_eq!(s, 201);
    assert_eq!(k["key"]["metrics"], json!(["plant1.line1.*"]));
    let key = format!("Bearer {}", k["secret"].as_str().unwrap());
    assert_eq!(t.call("POST", "/api/v1/datapoints", Some(&key), Some(points("plant1.line1.temp"))).await.0, 204);
    let (s, e) = t.call("POST", "/api/v1/datapoints", Some(&key), Some(points("plant1.line2.temp"))).await;
    assert_eq!(s, 403);
    assert_eq!(e["errors"][0], "no permission to write to metric 'plant1.line2.temp'");
    let bad = json!({"name": "x", "permission": "write", "metrics": ["has space"]});
    assert_eq!(t.admin("POST", "/api/v1/apikeys", Some(bad)).await.0, 400);

    let (_, c) = t
        .admin(
            "POST",
            "/api/v1/acl/check",
            Some(json!({"subject": {"kind": "api_key", "name": k["key"]["id"]}, "metric": "plant1.line2.temp"})),
        )
        .await;
    assert_eq!((c["read"].clone(), c["write"].clone()), (json!(false), json!(false)));

    // Audit: the key creation, and the refused write once.
    let (_, a) = t.admin("GET", "/api/v1/audit", None).await;
    let ev = a["events"].as_array().unwrap();
    let created = ev.iter().find(|e| e["action"] == "apikey.create" && e["outcome"] == "ok").unwrap();
    assert_eq!(created["target"], k["key"]["id"], "{created}");
    assert_eq!(ev.iter().filter(|e| e["action"] == "access.denied").count(), 1);
}

#[tokio::test]
async fn failed_logins_are_audited() {
    let t = T::new(AccessMode::Authenticated).await;
    let login = |u: &str, p: &str| json!({"username": u, "password": p});
    assert_eq!(t.call("POST", "/api/v1/auth/login", None, Some(login("admin", "wrong password"))).await.0, 401);
    assert_eq!(t.call("POST", "/api/v1/auth/login", None, Some(login("admin", ADMIN_PW))).await.0, 204);
    let (_, a) = t.admin("GET", "/api/v1/audit?action=auth.login", None).await;
    let ev = a["events"].as_array().unwrap();
    assert_eq!(ev.len(), 2);
    assert_eq!((ev[0]["outcome"].clone(), ev[0]["actor"].clone()), (json!("ok"), json!("admin")));
    assert_eq!((ev[1]["outcome"].clone(), ev[1]["actor"].clone()), (json!("denied"), json!("anonymous")));
    assert_eq!(ev[1]["target"], "admin");
}

fn site_points(metric: &str, site: &str, v: i64) -> Value {
    json!([{"name": metric, "tags": {"site": site, "line": "a"}, "datapoints": [[1000, v]]}])
}

#[tokio::test]
async fn rules_with_tag_conditions_limit_series() {
    let t = T::new(AccessMode::Authenticated).await;
    for (m, site, v) in [("temp", "plant1", 1), ("temp", "plant2", 2), ("speed", "plant2", 3), ("secret", "plant1", 4)]
    {
        assert_eq!(t.admin("POST", "/api/v1/datapoints", Some(site_points(m, site, v))).await.0, 204);
    }
    let body = json!({"name": "ann", "password": USER_PW});
    assert_eq!(t.admin("POST", "/api/v1/users", Some(body)).await.0, 201);
    let bad =
        json!({"subject": {"kind": "user", "name": "ann"}, "pattern": "*", "permission": "read", "tags": {"site": []}});
    assert_eq!(t.admin("POST", "/api/v1/acl", Some(bad)).await.0, 400, "a tag needs a value");
    let rule = json!({"subject": {"kind": "user", "name": "ann"}, "pattern": "temp", "permission": "read_write",
        "tags": {"site": ["plant1"]}});
    let (s, r) = t.admin("POST", "/api/v1/acl", Some(rule)).await;
    assert_eq!(s, 201, "{r}");
    assert_eq!(r["tags"], json!({"site": ["plant1"]}));
    let rule = json!({"subject": {"kind": "user", "name": "ann"}, "pattern": "speed", "permission": "read",
        "tags": {"site": ["plant1"]}});
    assert_eq!(t.admin("POST", "/api/v1/acl", Some(rule)).await.0, 201);
    let ann = basic("ann", USER_PW);

    // The admin fills the query cache with every series first.
    let cached = json!({"start_absolute": 0, "cache_time": 60, "metrics": [{"name": "temp"}]});
    let (_, q) = t.admin("POST", "/api/v1/datapoints/query", Some(cached.clone())).await;
    assert_eq!(q["queries"][0]["sample_size"], 2);
    // Ann sees only plant1, cache or not, and whatever she filters on.
    let (s, q) = t.call("POST", "/api/v1/datapoints/query", Some(&ann), Some(cached)).await;
    assert_eq!(s, 200, "{q}");
    assert_eq!(q["queries"][0]["sample_size"], 1);
    assert_eq!(q["queries"][0]["results"][0]["tags"]["site"], json!(["plant1"]));
    let q2 = json!({"start_absolute": 0, "metrics": [{"name": "temp", "tags": {"site": "plant2"}}]});
    let (_, q) = t.call("POST", "/api/v1/datapoints/query", Some(&ann), Some(q2)).await;
    assert_eq!(q["queries"][0]["sample_size"], 0);
    let grouped =
        json!({"start_absolute": 0, "metrics": [{"name": "temp", "group_by": [{"name": "tag", "tags": ["site"]}]}]});
    let (_, q) = t.call("POST", "/api/v1/datapoints/query", Some(&ann), Some(grouped)).await;
    assert_eq!(q["queries"][0]["results"].as_array().unwrap().len(), 1);
    let (_, q) = t.call("POST", "/api/v1/datapoints/query/tags", Some(&ann), Some(query("temp"))).await;
    assert_eq!(q["queries"][0]["results"][0]["tags"]["site"], json!(["plant1"]));
    assert_eq!(t.call("POST", "/api/v1/datapoints/query", Some(&ann), Some(query("secret"))).await.0, 403);

    // Listings: speed has no plant1 series, secret is not granted.
    let (_, names) = t.call("GET", "/api/v1/metricnames", Some(&ann), None).await;
    assert_eq!(names["results"], json!(["temp"]));
    let (_, vals) = t.call("GET", "/api/v1/tagvalues", Some(&ann), None).await;
    assert_eq!(vals["results"], json!(["a", "plant1"]));
    let (_, keys) = t.call("GET", "/api/v1/tagnames", Some(&ann), None).await;
    assert_eq!(keys["results"], json!(["line", "site"]));
    let (_, vals) = t.admin("GET", "/api/v1/tagvalues", None).await;
    assert_eq!(vals["results"], json!(["a", "plant1", "plant2"]));

    // Writes: points outside the allowed tags are refused, the whole batch.
    assert_eq!(t.call("POST", "/api/v1/datapoints", Some(&ann), Some(site_points("temp", "plant1", 5))).await.0, 204);
    let (s, e) = t.call("POST", "/api/v1/datapoints", Some(&ann), Some(site_points("temp", "plant2", 5))).await;
    assert_eq!(s, 403);
    assert!(e["errors"][0].as_str().unwrap().contains("site=plant2"), "{e}");
    let untagged = json!([{"name": "temp", "tags": {"line": "a"}, "datapoints": [[1000, 1]]}]);
    assert_eq!(t.call("POST", "/api/v1/datapoints", Some(&ann), Some(untagged)).await.0, 403);
    assert_eq!(
        t.call("POST", "/api/v1/datapoints", Some(&ann), Some(site_points("speed", "plant1", 5))).await.0,
        403,
        "read only"
    );

    // Deletes touch only the allowed series; a whole metric cannot go.
    assert_eq!(t.call("DELETE", "/api/v1/metric/temp", Some(&ann), None).await.0, 403);
    assert_eq!(t.call("POST", "/api/v1/datapoints/delete", Some(&ann), Some(query("temp"))).await.0, 204);
    let (_, q) = t.admin("POST", "/api/v1/datapoints/query", Some(query("temp"))).await;
    assert_eq!(q["queries"][0]["sample_size"], 1);
    assert_eq!(q["queries"][0]["results"][0]["tags"]["site"], json!(["plant2"]), "plant2 kept");

    // The check tool explains the metric and single series.
    let check = |tags: Value| json!({"subject": {"kind": "user", "name": "ann"}, "metric": "temp", "tags": tags});
    let (_, c) = t.admin("POST", "/api/v1/acl/check", Some(check(Value::Null))).await;
    assert_eq!((c["read"].as_bool(), c["write"].as_bool()), (Some(true), Some(true)), "{c}");
    assert_eq!(c["read_tags"], json!([{"site": ["plant1"]}]));
    assert!(c["reason"].as_str().unwrap().contains("site=plant1"), "{c}");
    let (_, c) = t.admin("POST", "/api/v1/acl/check", Some(check(json!({"site": "plant2"})))).await;
    assert_eq!((c["read"].as_bool(), c["write"].as_bool()), (Some(false), Some(false)), "{c}");
    let (_, c) = t.admin("POST", "/api/v1/acl/check", Some(check(json!({"site": "plant1", "line": "b"})))).await;
    assert_eq!(c["write"], true, "{c}");

    // A key limited by tags writes only its own site.
    let key = json!({"name": "plant1 collector", "rules": [{"pattern": "temp", "permission": "write", "tags": {"site": ["plant1"]}}]});
    let (s, k) = t.admin("POST", "/api/v1/apikeys", Some(key)).await;
    assert_eq!(s, 201, "{k}");
    assert_eq!(k["key"]["rules"][0]["tags"], json!({"site": ["plant1"]}));
    let bearer = format!("Bearer {}", k["secret"].as_str().unwrap());
    assert_eq!(
        t.call("POST", "/api/v1/datapoints", Some(&bearer), Some(site_points("temp", "plant1", 6))).await.0,
        204
    );
    assert_eq!(
        t.call("POST", "/api/v1/datapoints", Some(&bearer), Some(site_points("temp", "plant2", 6))).await.0,
        403
    );
}
