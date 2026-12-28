//! REST API tests, ported from the kairos-rs prototype.

use kairox_api::router;
use kairox_integration_tests::{delete, get, post_json};
use kairox_storage::memory::MemoryStore;
use serde_json::{Value, json};
use std::sync::Arc;

fn app() -> axum::Router {
    router(Arc::new(MemoryStore::new()))
}

fn seed() -> Value {
    json!([
        {"name": "cpu", "tags": {"host": "a", "dc": "x"}, "datapoints": [[1000, 1], [2000, 2], [61000, 10]]},
        {"name": "cpu", "tags": {"host": "b", "dc": "x"}, "datapoints": [[1000, 3], [2000, 4.5]]},
        {"name": "cpu", "tags": {"host": "c", "dc": "y"}, "timestamp": 1500, "value": 100}
    ])
}

#[tokio::test]
async fn write_and_raw_query() {
    let app = app();
    assert_eq!(post_json(&app, "/api/v1/datapoints", seed()).await.0, 204);
    let (s, r) = post_json(
        &app,
        "/api/v1/datapoints/query",
        json!({
            "start_absolute": 0, "end_absolute": 100000,
            "metrics": [{"name": "cpu", "tags": {"dc": ["x"]}}]
        }),
    )
    .await;
    assert_eq!(s, 200);
    let q = &r["queries"][0];
    assert_eq!(q["sample_size"], 5);
    assert_eq!(q["results"][0]["values"], json!([[1000, 1], [1000, 3], [2000, 2], [2000, 4.5], [61000, 10]]));
    assert_eq!(q["results"][0]["tags"], json!({"dc": ["x"], "host": ["a", "b"]}));
}

#[tokio::test]
async fn aggregators() {
    let app = app();
    post_json(&app, "/api/v1/datapoints", seed()).await;
    for (name, expect) in [
        ("sum", json!([[0, 110.5], [60000, 10.0]])),
        ("avg", json!([[0, 22.1], [60000, 10.0]])),
        ("min", json!([[0, 1.0], [60000, 10.0]])),
        ("max", json!([[0, 100.0], [60000, 10.0]])),
    ] {
        let (s, r) = post_json(&app, "/api/v1/datapoints/query", json!({
            "start_absolute": 0, "end_absolute": 100000,
            "metrics": [{"name": "cpu", "aggregators": [{"name": name, "align_sampling": true, "align_start_time": true, "sampling": {"value": 1, "unit": "minutes"}}]}]
        })).await;
        assert_eq!(s, 200, "{name}: {r}");
        assert_eq!(r["queries"][0]["results"][0]["values"], expect, "{name}");
    }
}

#[tokio::test]
async fn group_by_tag_and_errors() {
    let app = app();
    post_json(&app, "/api/v1/datapoints", seed()).await;
    let (_, r) = post_json(&app, "/api/v1/datapoints/query", json!({
        "start_absolute": 0,
        "metrics": [{"name": "cpu", "group_by": [{"name": "tag", "tags": ["dc"]}], "aggregators": [{"name": "sum", "sampling": {"value": 1, "unit": "hours"}}]}]
    })).await;
    let res = r["queries"][0]["results"].as_array().unwrap();
    assert_eq!(res.len(), 2);
    assert_eq!(res[0]["values"], json!([[1000, 20.5]]));
    assert_eq!(res[1]["group_by"][0]["group"], json!({"dc": "y"}));

    let (s, r) = post_json(&app, "/api/v1/datapoints", json!([{"name": "m", "datapoints": [[1, 1]]}])).await;
    assert_eq!(s, 400);
    assert!(r["errors"][0].as_str().unwrap().contains("tags count"));
    let (s, _) = post_json(&app, "/api/v1/datapoints/query", json!({"metrics": [{"name": "cpu"}]})).await;
    assert_eq!(s, 400);
}

/// The example worked through in the docs (guides/across-series): change both together.
#[tokio::test]
async fn across_series_aggregation() {
    let app = app();
    let ten = 36_000_000; // 10:00
    let minutes = |v: [i64; 3]| json!([[ten, v[0]], [ten + 1_200_000, v[1]], [ten + 2_400_000, v[2]]]);
    let data = json!([
        {"name": "tank.level", "tags": {"tank": "A", "area": "north"}, "datapoints": minutes([10, 20, 30])},
        {"name": "tank.level", "tags": {"tank": "B", "area": "north"}, "datapoints": minutes([25, 30, 35])},
        {"name": "tank.level", "tags": {"tank": "C", "area": "south"}, "datapoints": minutes([40, 50, 60])}
    ]);
    assert_eq!(post_json(&app, "/api/v1/datapoints", data).await.0, 204);
    let ask = async |metric: Value| {
        let q = json!({"start_absolute": ten, "end_absolute": ten + 3_599_999, "metrics": [metric]});
        let (s, r) = post_json(&app, "/api/v1/datapoints/query", q).await;
        (s, r)
    };
    let hourly = |name: &str| json!([{"name": name, "sampling": {"value": 1, "unit": "hours"}}]);

    // Pooled, as KairosDB: over the nine readings.
    for (name, want) in [("min", 10.0), ("max", 60.0), ("sum", 300.0)] {
        let (_, r) = ask(json!({"name": "tank.level", "aggregators": hourly(name)})).await;
        assert_eq!(r["queries"][0]["results"][0]["values"], json!([[ten, want]]), "{name}");
    }

    let across = json!({"aggregators": ["min", "max", "avg", "sum"]});
    let (s, r) =
        ask(json!({"name": "tank.level", "aggregators": hourly("avg"), "across_series": across.clone()})).await;
    assert_eq!(s, 200, "{r}");
    let results = r["queries"][0]["results"].as_array().unwrap();
    let got: Vec<&Value> = results.iter().map(|x| &x["values"][0][1]).collect();
    assert_eq!(got, [&json!(20.0), &json!(50.0), &json!(100.0 / 3.0), &json!(100.0)]);
    assert_eq!(results[3]["across_series"], json!({"aggregator": "sum", "series": 3, "series_count": [[ten, 3]]}));

    let (_, r) =
        ask(json!({"name": "tank.level", "aggregators": hourly("avg"), "across_series": {"aggregators": ["sum"]},
        "group_by": [{"name": "tag", "tags": ["area"]}]}))
        .await;
    let got: Vec<&Value> = r["queries"][0]["results"].as_array().unwrap().iter().map(|x| &x["values"][0][1]).collect();
    assert_eq!(got, [&json!(50.0), &json!(50.0)], "A + B in the north, C in the south");

    let (s, r) = ask(json!({"name": "tank.level", "across_series": across})).await;
    assert_eq!(s, 400);
    assert!(r["errors"][0].as_str().unwrap().contains("across_series needs an aggregator"), "{r}");
}

#[tokio::test]
async fn data_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    {
        let app = router(Arc::new(MemoryStore::open(dir.path()).unwrap()));
        post_json(&app, "/api/v1/datapoints", seed()).await;
    }
    let app = router(Arc::new(MemoryStore::open(dir.path()).unwrap()));
    let (_, r) = post_json(
        &app,
        "/api/v1/datapoints/query",
        json!({
            "start_absolute": 0, "metrics": [{"name": "cpu", "aggregators": [{"name": "sum", "sampling": {"value": 1, "unit": "hours"}}]}]
        }),
    )
    .await;
    assert_eq!(r["queries"][0]["results"][0]["values"], json!([[1000, 120.5]]));
}

#[tokio::test]
async fn metricnames_version_health() {
    let app = app();
    post_json(&app, "/api/v1/datapoints", seed()).await;
    assert_eq!(get(&app, "/api/v1/metricnames").await.1, json!({"results": ["cpu"]}));
    assert!(get(&app, "/api/v1/version").await.1["version"].as_str().unwrap().starts_with("KairoX "));
    assert_eq!(get(&app, "/api/v1/health/check").await.0, 204);
}

#[tokio::test]
async fn names_and_prefix() {
    let app = app();
    post_json(&app, "/api/v1/datapoints", seed()).await;
    post_json(
        &app,
        "/api/v1/datapoints",
        json!({"name": "disk.used", "tags": {"host": "a"}, "timestamp": 1, "value": 1}),
    )
    .await;
    assert_eq!(get(&app, "/api/v1/metricnames?prefix=di").await.1, json!({"results": ["disk.used"]}));
    assert_eq!(get(&app, "/api/v1/tagnames").await.1, json!({"results": ["dc", "host"]}));
    assert_eq!(get(&app, "/api/v1/tagvalues").await.1, json!({"results": ["a", "b", "c", "x", "y"]}));
    let (s, st) = get(&app, "/api/v1/health/status").await;
    assert_eq!(s, 200);
    assert!(st[0].as_str().unwrap().contains("OK"));
}

#[tokio::test]
async fn query_tags_endpoint() {
    let app = app();
    post_json(&app, "/api/v1/datapoints", seed()).await;
    let (s, r) = post_json(
        &app,
        "/api/v1/datapoints/query/tags",
        json!({"start_absolute": 0, "end_absolute": 100000, "metrics": [{"name": "cpu", "tags": {"dc": "x"}}]}),
    )
    .await;
    assert_eq!(s, 200, "{r}");
    assert_eq!(
        r,
        json!({"queries": [{"results": [{"name": "cpu", "tags": {"dc": ["x"], "host": ["a", "b"]}, "values": []}]}]})
    );
}

#[tokio::test]
async fn delete_points_and_metric() {
    let app = app();
    post_json(&app, "/api/v1/datapoints", seed()).await;
    let (s, _) = post_json(
        &app,
        "/api/v1/datapoints/delete",
        json!({"start_absolute": 0, "end_absolute": 1500, "metrics": [{"name": "cpu", "tags": {"host": ["a", "b"]}}]}),
    )
    .await;
    assert_eq!(s, 204);
    let (_, r) = post_json(
        &app,
        "/api/v1/datapoints/query",
        json!({"start_absolute": 0, "end_absolute": 100000, "metrics": [{"name": "cpu"}]}),
    )
    .await;
    assert_eq!(r["queries"][0]["results"][0]["values"], json!([[1500, 100], [2000, 2], [2000, 4.5], [61000, 10]]));

    assert_eq!(delete(&app, "/api/v1/metric/cpu").await, 204);
    assert_eq!(get(&app, "/api/v1/metricnames").await.1, json!({"results": []}));
    let (_, r) =
        post_json(&app, "/api/v1/datapoints/query", json!({"start_absolute": 0, "metrics": [{"name": "cpu"}]})).await;
    assert_eq!(r["queries"][0]["results"][0]["values"], json!([]));
}

#[tokio::test]
async fn aggregator_chain_and_new_aggregators() {
    let app = app();
    post_json(&app, "/api/v1/datapoints", seed()).await;
    let q = |aggs: Value| json!({"start_absolute": 0, "end_absolute": 100000, "metrics": [{"name": "cpu", "tags": {"host": "a"}, "aggregators": aggs}]});
    let (_, r) =
        post_json(&app, "/api/v1/datapoints/query", q(json!([{"name": "diff"}, {"name": "scale", "factor": 10}])))
            .await;
    assert_eq!(r["queries"][0]["results"][0]["values"], json!([[2000, 10.0], [61000, 80.0]]));
    let (_, r) = post_json(&app, "/api/v1/datapoints/query", q(json!([{"name": "rate", "unit": "seconds"}]))).await;
    assert_eq!(r["queries"][0]["results"][0]["values"], json!([[2000, 1.0], [61000, 8.0 / 59.0]]));
    let (_, r) = post_json(
        &app,
        "/api/v1/datapoints/query",
        q(json!([{"name": "percentile", "percentile": 0.5, "sampling": {"value": 1, "unit": "hours"}, "align_sampling": true, "align_start_time": true}])),
    )
    .await;
    assert_eq!(r["queries"][0]["results"][0]["values"], json!([[0, 2.0]]));
    let (s, r) = post_json(&app, "/api/v1/datapoints/query", q(json!([{"name": "div", "divisor": 0}]))).await;
    assert_eq!(s, 400);
    assert!(r["errors"][0].as_str().unwrap().contains("divisor"), "{r}");
}

#[tokio::test]
async fn calendar_month_buckets_with_time_zone() {
    let app = app();
    // 2024-01-31T23:30:00Z is already February 1st in Kolkata (UTC+5:30).
    post_json(
        &app,
        "/api/v1/datapoints",
        json!({"name": "m", "tags": {"k": "v"}, "datapoints": [[1706743800000i64, 1], [1706659200000i64, 2]]}),
    )
    .await;
    let (s, r) = post_json(
        &app,
        "/api/v1/datapoints/query",
        json!({"start_absolute": 1704067200000i64, "end_absolute": 1709251200000i64, "time_zone": "Asia/Kolkata",
               "metrics": [{"name": "m", "aggregators": [{"name": "count", "sampling": {"value": 1, "unit": "months"}, "align_sampling": true, "align_start_time": true}]}]}),
    )
    .await;
    assert_eq!(s, 200, "{r}");
    // Buckets start at local midnight on the 1st: 2024-01-01 and 2024-02-01 in +05:30.
    assert_eq!(r["queries"][0]["results"][0]["values"], json!([[1704047400000i64, 1], [1706725800000i64, 1]]));
}

#[tokio::test]
async fn data_quality_per_value() {
    let app = app();
    let body = json!([{"name": "q", "tags": {"h": "a"}, "datapoints": [[1000, 1], [2000, 50, "bad"], [3000, 3, "uncertain"]]}]);
    assert_eq!(post_json(&app, "/api/v1/datapoints", body).await.0, 204);

    // Raw queries keep the KairosDB shape unless asked for quality.
    let raw = json!({"start_absolute": 0, "metrics": [{"name": "q"}]});
    let (_, r) = post_json(&app, "/api/v1/datapoints/query", raw).await;
    assert_eq!(r["queries"][0]["results"][0]["values"], json!([[1000, 1], [2000, 50], [3000, 3]]));
    let with_q = json!({"start_absolute": 0, "metrics": [{"name": "q", "include_quality": true}]});
    let (_, r) = post_json(&app, "/api/v1/datapoints/query", with_q).await;
    assert_eq!(
        r["queries"][0]["results"][0]["values"],
        json!([[1000, 1, "good"], [2000, 50, "bad"], [3000, 3, "uncertain"]])
    );

    // Aggregates leave the bad value out.
    let agg = json!({"start_absolute": 0, "metrics": [{"name": "q",
        "aggregators": [{"name": "sum", "sampling": {"value": 1, "unit": "hours"}}]}]});
    let (_, r) = post_json(&app, "/api/v1/datapoints/query", agg).await;
    assert_eq!(r["queries"][0]["results"][0]["values"][0][1], json!(4.0));

    let bad = json!({"start_absolute": 0, "metrics": [{"name": "q", "include_quality": true,
        "aggregators": [{"name": "sum"}]}]});
    assert_eq!(post_json(&app, "/api/v1/datapoints/query", bad).await.0, 400);
}

#[tokio::test]
async fn historian_aggregates() {
    let app = router(Arc::new(MemoryStore::new()));
    // A pump: running (1) from 0 to 30 min, stopped to 50 min, running after.
    let m = 60_000;
    let body = json!([{"name": "pump.run", "tags": {"p": "1"}, "datapoints": [[0, 1], [30 * m, 0], [50 * m, 1]]},
                      {"name": "flow", "tags": {"p": "1"}, "datapoints": [[0, 0], [9 * m, 0], [10 * m, 100], [20 * m, 100]]}]);
    assert_eq!(post_json(&app, "/api/v1/datapoints", body).await.0, 204);
    let q = |name: &str, agg: serde_json::Value| {
        json!({"start_absolute": 0, "end_absolute": 80 * m - 1,
               "metrics": [{"name": name, "aggregators": [agg]}]})
    };
    let values = |r: &serde_json::Value| r["queries"][0]["results"][0]["values"].clone();
    let (s, r) = post_json(
        &app,
        "/api/v1/datapoints/query",
        q(
            "pump.run",
            json!({"name": "duration_in_state",
        "state": 1, "unit": "minutes", "sampling": {"value": 40, "unit": "minutes"}}),
        ),
    )
    .await;
    assert_eq!(s, 200, "{r}");
    assert_eq!(values(&r), json!([[0, 30.0], [40 * m, 30.0 - 1.0 / 60_000.0]]), "to the query end, inclusive ms");
    let (_, r) = post_json(
        &app,
        "/api/v1/datapoints/query",
        q(
            "flow",
            json!({"name": "twa",
        "sampling": {"value": 10, "unit": "minutes"}}),
        ),
    )
    .await;
    assert_eq!(values(&r), json!([[0, 5.0], [10 * m, 100.0]]));
    let (_, r) = post_json(
        &app,
        "/api/v1/datapoints/query",
        q(
            "flow",
            json!({"name": "at_time",
        "sampling": {"value": 5, "unit": "minutes"}}),
        ),
    )
    .await;
    assert_eq!(
        values(&r).as_array().unwrap()[..4],
        [json!([0, 0]), json!([5 * m, 0]), json!([10 * m, 100]), json!([15 * m, 100])]
    );
    let (s, r) = post_json(&app, "/api/v1/datapoints/query", q("flow", json!({"name": "twa"}))).await;
    assert_eq!((s, r["errors"][0].as_str().unwrap().contains("sampling")), (400, true), "{r}");
}

#[tokio::test]
async fn string_boolean_and_state_values() {
    let app = router(Arc::new(MemoryStore::new()));
    let body = json!([
        {"name": "valve.open", "tags": {"v": "1"}, "datapoints": [[0, false], [10, true], [40, false]]},
        {"name": "pump.state", "tags": {"p": "1"}, "datapoints": [[0, "RUN"], [10, "STOP"], [25, "RUN"]]},
        {"name": "batch.id", "type": "string", "tags": {"l": "1"}, "datapoints": [[5, "0042"]]}
    ]);
    assert_eq!(post_json(&app, "/api/v1/datapoints", body).await.0, 204);
    let q = |name: &str, aggs: serde_json::Value| json!({"start_absolute": 0, "end_absolute": 49, "metrics": [{"name": name, "aggregators": aggs}]});
    let values = |r: &serde_json::Value| r["queries"][0]["results"][0]["values"].clone();
    let run = |b: serde_json::Value| {
        let app = app.clone();
        async move {
            let (s, r) = post_json(&app, "/api/v1/datapoints/query", b).await;
            assert_eq!(s, 200, "{r}");
            values(&r)
        }
    };
    // Raw values come back with their type.
    assert_eq!(run(q("valve.open", json!([]))).await, json!([[0, false], [10, true], [40, false]]));
    assert_eq!(run(q("pump.state", json!([]))).await, json!([[0, "RUN"], [10, "STOP"], [25, "RUN"]]));
    assert_eq!(run(q("batch.id", json!([]))).await, json!([[5, "0042"]]), "type string keeps leading zeros");
    // Booleans count as 0 and 1 in numeric aggregators: fraction of points open.
    let avg = json!([{"name": "avg", "sampling": {"value": 1, "unit": "minutes"}}]);
    assert_eq!(run(q("valve.open", avg.clone())).await, json!([[0, 1.0 / 3.0]]));
    // Numeric aggregators skip text; count, first and last take it.
    assert_eq!(run(q("pump.state", avg)).await, json!([]));
    let last = json!([{"name": "last", "sampling": {"value": 1, "unit": "minutes"}}]);
    assert_eq!(run(q("pump.state", last)).await, json!([[25, "RUN"]]));
    let count = json!([{"name": "count", "sampling": {"value": 1, "unit": "minutes"}}]);
    assert_eq!(run(q("pump.state", count)).await, json!([[0, 3]]));
    // Time in a named state, held until the next point and the query end (49).
    let dis = json!([{"name": "duration_in_state", "state": "RUN", "sampling": {"value": 1, "unit": "minutes"}}]);
    assert_eq!(run(q("pump.state", dis)).await, json!([[0, 34.0]]));
    let open = json!([{"name": "duration_in_state", "state": true, "sampling": {"value": 1, "unit": "minutes"}}]);
    assert_eq!(run(q("valve.open", open)).await, json!([[0, 30.0]]));
    let at = json!([{"name": "at_time", "sampling": {"value": 20, "unit": "milliseconds"}}]);
    assert_eq!(run(q("pump.state", at)).await, json!([[0, "RUN"], [20, "STOP"], [40, "RUN"]]));
}

/// A storage backend that is down: every read and write fails with
/// `Unavailable`, as Cassandra does when it cannot be reached. With `true`,
/// Cassandra is reachable but reads time out (a large query at the
/// consistency level): `Timeout` instead.
struct DownBackend(bool);

fn down<T>() -> kairox_core::Result<T> {
    Err(kairox_core::Error::Unavailable("cassandra: down".into()))
}

#[async_trait::async_trait]
impl kairox_storage::SeriesIndex for DownBackend {
    async fn metric_names(&self) -> kairox_core::Result<Vec<String>> {
        down()
    }
    async fn tag_names(&self) -> kairox_core::Result<Vec<String>> {
        down()
    }
    async fn tag_values(&self) -> kairox_core::Result<Vec<String>> {
        down()
    }
    async fn series(
        &self,
        _: &str,
        _: &kairox_storage::TagFilter,
        _: i64,
        _: i64,
    ) -> kairox_core::Result<Vec<kairox_core::Tags>> {
        down()
    }
}

#[async_trait::async_trait]
impl kairox_storage::MetaStore for DownBackend {
    async fn health(&self) -> kairox_core::Result<()> {
        down()
    }
}

impl kairox_storage::ServiceKeyStore for DownBackend {}

#[async_trait::async_trait]
impl kairox_storage::PointStore for DownBackend {
    async fn write(&self, _: Vec<kairox_core::WriteBatch>) -> kairox_core::Result<()> {
        down()
    }
    async fn scan(
        &self,
        _: &str,
        _: i64,
        _: i64,
        _: &kairox_storage::TagFilter,
    ) -> kairox_core::Result<Vec<kairox_storage::SeriesData>> {
        if self.0 {
            return Err(kairox_core::Error::Timeout("cassandra: read timeout at LOCAL_QUORUM".into()));
        }
        down()
    }
    async fn delete_range(&self, _: &str, _: i64, _: i64, _: &kairox_storage::TagFilter) -> kairox_core::Result<()> {
        down()
    }
    async fn delete_metric(&self, _: &str) -> kairox_core::Result<()> {
        down()
    }
}

/// Field report: with Cassandra down, queries failed with 503 although the
/// write-ahead log held the points. They are answered from the log, with
/// `X-KairoX-Partial: storage-unavailable`.
#[tokio::test(flavor = "multi_thread")]
async fn storage_down_query_answers_from_the_wal_marked_partial() {
    use kairox_storage::buffered::{BufferConfig, BufferedStore};
    let dir = tempfile::tempdir().unwrap();
    let store =
        BufferedStore::open(Arc::new(DownBackend(false)), BufferConfig::new(kairox_wal::WalConfig::new(dir.path())))
            .unwrap();
    let app = router(Arc::new(store));
    let (s, _) = post_json(&app, "/api/v1/datapoints", seed()).await;
    assert_eq!(s, 204);
    let q = json!({"start_absolute": 0, "metrics": [{"name": "cpu"}]});
    let req = axum::http::Request::post("/api/v1/datapoints/query")
        .header("content-type", "application/json")
        .body(axum::body::Body::from(q.to_string()))
        .unwrap();
    let (s, h, r) = kairox_integration_tests::send_full(&app, req).await;
    assert_eq!(s, 200, "{r}");
    assert_eq!(h.get("x-kairox-partial").unwrap(), "storage-unavailable");
    assert!(r["queries"][0]["sample_size"].as_u64().unwrap() > 0, "{r}");

    // A healthy store answers without the header.
    let app = app_with_seed().await;
    let req = axum::http::Request::post("/api/v1/datapoints/query")
        .header("content-type", "application/json")
        .body(axum::body::Body::from(q.to_string()))
        .unwrap();
    let (s, h, _) = kairox_integration_tests::send_full(&app, req).await;
    assert_eq!(s, 200);
    assert!(h.get("x-kairox-partial").is_none());
}

/// The Query Explorer shows the query time apart from the time to send and draw the answer.
#[tokio::test]
async fn query_answers_with_its_time_on_the_server() {
    let app = app_with_seed().await;
    let q = json!({"start_absolute": 0, "metrics": [{"name": "cpu"}]});
    let req = axum::http::Request::post("/api/v1/datapoints/query")
        .header("content-type", "application/json")
        .body(axum::body::Body::from(q.to_string()))
        .unwrap();
    let (s, h, _) = kairox_integration_tests::send_full(&app, req).await;
    assert_eq!(s, 200);
    let timing = h.get("server-timing").unwrap().to_str().unwrap();
    let ms: f64 = timing.strip_prefix("query;dur=").unwrap().parse().unwrap();
    assert!(ms >= 0.0, "{timing}");
}

/// Run-2 field report: a big query timing out on a reachable Cassandra came
/// back 200 with only the log tail, marked partial. A timeout is not an
/// outage: it stays an error (504), with no partial answer.
#[tokio::test(flavor = "multi_thread")]
async fn storage_read_timeout_is_504_not_partial() {
    use kairox_storage::buffered::{BufferConfig, BufferedStore};
    let dir = tempfile::tempdir().unwrap();
    let store =
        BufferedStore::open(Arc::new(DownBackend(true)), BufferConfig::new(kairox_wal::WalConfig::new(dir.path())))
            .unwrap();
    let app = router(Arc::new(store));
    assert_eq!(post_json(&app, "/api/v1/datapoints", seed()).await.0, 204);
    let q = json!({"start_absolute": 0, "metrics": [{"name": "cpu"}]});
    let req = axum::http::Request::post("/api/v1/datapoints/query")
        .header("content-type", "application/json")
        .body(axum::body::Body::from(q.to_string()))
        .unwrap();
    let (s, h, r) = kairox_integration_tests::send_full(&app, req).await;
    assert_eq!(s, 504, "{r}");
    assert!(h.get("x-kairox-partial").is_none());
}

async fn app_with_seed() -> axum::Router {
    let a = app();
    assert_eq!(post_json(&a, "/api/v1/datapoints", seed()).await.0, 204);
    a
}
