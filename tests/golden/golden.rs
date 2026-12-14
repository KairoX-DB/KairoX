//! Golden tests: every case recorded from a real KairosDB 1.3 by
//! `tests/golden/record.py` is replayed against KairoX and the JSON
//! responses must match: integers (timestamps, counts) exactly, other
//! numbers to 1e-9 relative.

use kairox_api::router;
use kairox_integration_tests::post_json;
use kairox_storage::memory::MemoryStore;
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;

/// Known, accepted differences: case name -> reason.
const ACCEPTED: &[(&str, &str)] = &[];

fn diff(path: &str, want: &Value, got: &Value, out: &mut Vec<String>) {
    match (want, got) {
        // Integers (timestamps, counts) exactly: a relative tolerance would
        // hide a 1 ms bucketing difference on epoch-millisecond timestamps.
        (Value::Number(a), Value::Number(b)) if a.is_i64() && b.is_i64() => {
            if a != b {
                out.push(format!("{path}: want {a}, got {b}"));
            }
        }
        (Value::Number(a), Value::Number(b)) => {
            let (a, b) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            if (a - b).abs() > 1e-9 * a.abs().max(b.abs()).max(1.0) {
                out.push(format!("{path}: want {a}, got {b}"));
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                out.push(format!("{path}: want {} items, got {}", a.len(), b.len()));
            }
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                diff(&format!("{path}[{i}]"), x, y, out);
            }
        }
        (Value::Object(a), Value::Object(b)) => {
            for (k, x) in a {
                match b.get(k) {
                    Some(y) => diff(&format!("{path}.{k}"), x, y, out),
                    None => out.push(format!("{path}.{k}: missing")),
                }
            }
            for k in b.keys().filter(|k| !a.contains_key(*k)) {
                out.push(format!("{path}.{k}: unexpected"));
            }
        }
        _ if want == got => {}
        _ => out.push(format!("{path}: want {want}, got {got}")),
    }
}

/// KairosDB merges series through a heap, so points of different series
/// with the same timestamp come back in no defined order. Sort them by value
/// inside every `values` array before comparing.
///
/// Tag values come back as a set: KairosDB lists them sorted for tag groups
/// but in Java hash order for time, value and bin groups. Sort them too.
fn normalize_ties(v: &mut Value) {
    match v {
        Value::Object(m) => {
            for (k, x) in m.iter_mut() {
                if k == "tags"
                    && let Value::Object(tags) = x
                {
                    for vals in tags.values_mut() {
                        if let Value::Array(a) = vals {
                            a.sort_by_key(|p| p.to_string());
                        }
                    }
                } else if k == "values"
                    && let Value::Array(points) = x
                {
                    points.sort_by(|a, b| {
                        let key = |p: &Value| (p[0].as_i64().unwrap_or(0), p[1].as_f64().unwrap_or(f64::NAN));
                        let (ta, va) = key(a);
                        let (tb, vb) = key(b);
                        ta.cmp(&tb).then(va.total_cmp(&vb))
                    });
                } else {
                    normalize_ties(x);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(normalize_ties),
        _ => {}
    }
}

fn load(dir: &Path, file: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(dir.join(file)).unwrap()).unwrap()
}

fn case_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".json") && !n.starts_with('_'))
        .collect();
    names.sort();
    assert!(names.len() >= 30, "golden cases present");
    names
}

/// Run one case against `app` (its data already loaded). `split` sets the
/// query's `split_reads` option. Returns the differences, if any.
async fn check_case(app: &axum::Router, dir: &Path, file: &str, split: Option<bool>) -> Option<String> {
    let name = file.trim_end_matches(".json");
    let case = load(dir, file);
    let path = case["path"].as_str().unwrap_or("/api/v1/datapoints/query");
    let mut query = case["query"].clone();
    if let (Some(on), Some(q)) = (split, query.as_object_mut()) {
        q.insert("split_reads".into(), Value::Bool(on));
    }
    let (status, mut got) = post_json(app, path, query).await;
    let mut d = Vec::new();
    if status as u64 != case["status"].as_u64().unwrap() {
        d.push(format!("status: want {}, got {status}", case["status"]));
    }
    // KAIROX_GOLDEN_DUMP=<dir> writes KairoX's answers there, to compare by hand.
    if let Ok(dump) = std::env::var("KAIROX_GOLDEN_DUMP") {
        let _ = std::fs::write(Path::new(&dump).join(file), serde_json::to_string_pretty(&got).unwrap());
    }
    let mut want = case["response"].clone();
    normalize_ties(&mut want);
    normalize_ties(&mut got);
    diff("", &want, &got, &mut d);
    if d.is_empty() {
        return None;
    }
    if let Some((_, why)) = ACCEPTED.iter().find(|(n, _)| *n == name) {
        eprintln!("{name}: accepted difference ({why})");
        return None;
    }
    d.truncate(8);
    Some(format!("{name}:\n    {}", d.join("\n    ")))
}

fn cases_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("golden/cases")
}

#[tokio::test]
async fn golden_cases_match_kairosdb() {
    let dir = cases_dir();
    let names = case_names(&dir);
    let mut failures = Vec::new();
    // A fresh in-memory store per case, as the recorder used a fresh KairosDB.
    for file in &names {
        let app = router(Arc::new(MemoryStore::new()));
        let data = load(&dir, &format!("_data_{}.json", load(&dir, file)["data"].as_str().unwrap()));
        assert_eq!(post_json(&app, "/api/v1/datapoints", data).await.0, 204);
        failures.extend(check_case(&app, &dir, file, None).await);
    }
    assert!(failures.is_empty(), "{} of {} golden cases differ:\n{}", failures.len(), names.len(), failures.join("\n"));
}

/// The same cases on a real Cassandra, with split reads off and on (7
/// slices, so slice edges fall inside storage rows and between points).
/// Set `KAIROX_TEST_CASSANDRA=host:9042` to run; skipped otherwise.
#[tokio::test(flavor = "multi_thread")]
async fn golden_cases_match_kairosdb_on_cassandra_split_and_not() {
    use kairox_storage_cassandra::{CassandraConfig, CassandraStore};
    let Some(cp) = std::env::var("KAIROX_TEST_CASSANDRA").ok().filter(|s| !s.is_empty()) else {
        eprintln!("KAIROX_TEST_CASSANDRA not set; skipping");
        return;
    };
    let mut cfg = CassandraConfig::new(vec![cp]);
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() % 1_000_000_000;
    cfg.keyspace = format!("kairox_test_golden_{n}");
    cfg.split_slices = 7;
    let ks = cfg.keyspace.clone();
    let store = Arc::new(CassandraStore::connect(cfg).await.expect("connect"));
    let app = router(store.clone());

    // The data sets use different metric names, so one keyspace holds them all.
    let dir = cases_dir();
    let names = case_names(&dir);
    for e in std::fs::read_dir(&dir).unwrap() {
        let f = e.unwrap().file_name().into_string().unwrap();
        if f.starts_with("_data_") {
            assert_eq!(post_json(&app, "/api/v1/datapoints", load(&dir, &f)).await.0, 204, "{f}");
        }
    }
    let mut failures = Vec::new();
    for split in [Some(false), Some(true)] {
        for file in &names {
            if let Some(f) = check_case(&app, &dir, file, split).await {
                failures.push(format!("split_reads={split:?} {f}"));
            }
        }
    }
    if let Ok(s) =
        scylla::client::session_builder::SessionBuilder::new().known_nodes(&store.config().contact_points).build().await
    {
        let _ = s.query_unpaged(format!("DROP KEYSPACE IF EXISTS {ks}"), &[]).await;
    }
    assert!(
        failures.is_empty(),
        "{} of {} runs differ on Cassandra:\n{}",
        failures.len(),
        2 * names.len(),
        failures.join("\n")
    );
}
