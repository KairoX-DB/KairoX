use super::*;
use crate::export::{Compression, ExportSpec, Format};
use crate::import::{ImportFormat, ImportSpec, UPLOAD};
use kairox_auth::MemorySecretStore;
use kairox_core::{Point, Quality, Tags, Value, WriteBatch};
use kairox_storage::TagFilter;
use kairox_storage::memory::MemoryStore;
use serde_json::{Value as J, json};
use std::sync::Mutex;

const T0: i64 = 1_700_000_000_000;
const DAY: i64 = 24 * 3600 * 1000;

fn tags(pairs: &[(&str, &str)]) -> Tags {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

async fn sample() -> Arc<dyn Storage> {
    let s: Arc<dyn Storage> = Arc::new(MemoryStore::new());
    s.write(vec![
        WriteBatch {
            name: "boiler.temp".into(),
            tags: tags(&[("site", "p1"), ("note", "a,\"b\"")]),
            points: vec![
                Point::new(T0, Value::Double(81.5)),
                Point::new(T0 + 1000, Value::Double(2.0)),
                Point::with_quality(T0 + DAY + 5, Value::Double(0.0), Quality::Bad),
            ],
        },
        WriteBatch {
            name: "boiler.count".into(),
            tags: tags(&[("site", "p2")]),
            points: vec![
                Point::new(T0, Value::Long(i64::MAX)),
                Point::with_quality(T0 + 10, Value::Long(-3), Quality::Uncertain),
            ],
        },
        WriteBatch {
            name: "other".into(),
            tags: tags(&[("site", "p1")]),
            points: vec![Point::new(T0, Value::Long(1))],
        },
    ])
    .await
    .unwrap();
    s
}

async fn jobs_on(store: Arc<dyn Storage>, dir: &Path) -> Jobs {
    let mut cfg = JobsConfig::new(dir);
    cfg.points_per_sec = 0;
    Jobs::open(store, Arc::new(MemorySecretStore::default()), Arc::new(MemorySecretStore::default()), None, cfg)
        .await
        .unwrap()
}

async fn finish(jobs: &Jobs, id: &str) -> Job {
    let j = jobs.wait(id, Duration::from_secs(30)).await.unwrap();
    assert!(j.status.finished(), "job did not finish: {j:?}");
    j
}

async fn dump(s: &Arc<dyn Storage>) -> Vec<(String, Tags, Vec<Point>)> {
    let mut out = Vec::new();
    for m in s.metric_names().await.unwrap() {
        for d in s.scan(&m, 0, i64::MAX / 2, &TagFilter::all()).await.unwrap() {
            out.push((m.clone(), d.tags, d.points));
        }
    }
    out
}

async fn round_trip(format: Format, compression: Compression) {
    let dir = tempfile::tempdir().unwrap();
    let src = sample().await;
    let jobs = jobs_on(src.clone(), dir.path()).await;
    let spec = ExportSpec {
        metrics: vec!["boiler.*".into()],
        tags: Default::default(),
        start: T0 - DAY,
        end: Some(T0 + 3 * DAY),
        format,
        compression,
        ..Default::default()
    };
    let job = jobs.submit(JobSpec::Export(spec), "admin").await.unwrap();
    let job = finish(&jobs, &job.id).await;
    assert_eq!(job.status, Status::Succeeded, "{:?}", job.error);
    assert_eq!(job.summary.as_ref().unwrap()["points"], 5);
    assert_eq!(job.files.len(), 2);
    let data = jobs.file(&job.id, &job.files[0].name).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(jobs.file(&job.id, "manifest.json").unwrap()).unwrap()).unwrap();
    assert_eq!(manifest["files"][0]["sha256"], job.files[0].sha256.as_str());

    // Import into an empty store, format detected from the file.
    let dst: Arc<dyn Storage> = Arc::new(MemoryStore::new());
    let jobs2 = jobs_on(dst.clone(), &dir.path().join("dst")).await;
    let (id, d) = jobs2.new_id().unwrap();
    std::fs::copy(&data, d.join(UPLOAD)).unwrap();
    let spec = ImportSpec { format: ImportFormat::Auto, ..Default::default() };
    jobs2.submit_with_id(id.clone(), JobSpec::Import(spec), "admin").await.unwrap();
    let job = finish(&jobs2, &id).await;
    assert_eq!(job.status, Status::Succeeded, "{:?}", job.error);
    assert_eq!(job.summary.as_ref().unwrap()["points"], 5, "{:?}", job.summary);
    assert_eq!(job.summary.as_ref().unwrap()["rejected"], 0, "{:?}", job.summary);

    let mut want = dump(&src).await;
    want.retain(|(m, ..)| m.starts_with("boiler."));
    assert_eq!(dump(&dst).await, want, "{format:?} {compression:?}");
}

#[tokio::test]
async fn export_import_jsonl_zstd() {
    round_trip(Format::Jsonl, Compression::Zstd).await;
}

#[tokio::test]
async fn export_import_csv_gzip() {
    round_trip(Format::Csv, Compression::Gzip).await;
}

#[tokio::test]
async fn export_import_csv_plain() {
    round_trip(Format::Csv, Compression::None).await;
}

#[tokio::test]
async fn export_import_parquet() {
    round_trip(Format::Parquet, Compression::Zstd).await;
}

#[tokio::test]
async fn export_filters_and_validation() {
    let dir = tempfile::tempdir().unwrap();
    let jobs = jobs_on(sample().await, dir.path()).await;
    let mut tags = BTreeMap::new();
    tags.insert("site".to_string(), vec!["p1".to_string()]);
    let spec = ExportSpec {
        metrics: vec!["boiler.temp".into(), "boiler.count".into(), "nope".into()],
        tags,
        start: T0,
        end: Some(T0 + 2000),
        format: Format::Jsonl,
        compression: Compression::None,
        ..Default::default()
    };
    let job = jobs.submit(JobSpec::Export(spec), "admin").await.unwrap();
    let job = finish(&jobs, &job.id).await;
    let s = job.summary.unwrap();
    assert_eq!(s["points"], 2);
    assert_eq!(s["missing"], serde_json::json!(["nope"]));
    let text = std::fs::read_to_string(jobs.file(&job.id, "data.jsonl").unwrap()).unwrap();
    assert_eq!(text.lines().count(), 1);

    let bad = ExportSpec {
        metrics: vec![" ".into()],
        tags: Default::default(),
        start: 0,
        end: None,
        format: Format::Csv,
        compression: Compression::None,
        ..Default::default()
    };
    assert!(matches!(jobs.submit(JobSpec::Export(bad), "admin").await, Err(SubmitError::Invalid(_))));
}

#[tokio::test]
async fn import_dry_run_and_errors() {
    let dir = tempfile::tempdir().unwrap();
    let store: Arc<dyn Storage> = Arc::new(MemoryStore::new());
    let jobs = jobs_on(store.clone(), dir.path()).await;
    let body = format!(
        "{}\nnot json\n{}\n",
        r#"{"name":"m","tags":{"h":"a"},"datapoints":[[1,1],[2,2.5,"bad"]]}"#,
        r#"{"name":"m","tags":{},"datapoints":[[3,1]]}"#
    );
    for dry_run in [true, false] {
        let (id, d) = jobs.new_id().unwrap();
        std::fs::write(d.join(UPLOAD), &body).unwrap();
        let spec = ImportSpec {
            format: ImportFormat::Jsonl,
            dry_run,
            file_name: Some("x.jsonl".into()),
            ..Default::default()
        };
        jobs.submit_with_id(id.clone(), JobSpec::Import(spec), "admin").await.unwrap();
        let job = finish(&jobs, &id).await;
        assert_eq!(job.status, Status::Succeeded, "{:?}", job.error);
        let s = job.summary.unwrap();
        assert_eq!(s["points"], 2);
        assert_eq!(s["rejected"], 2, "{s}");
        let errs = s["errors"].as_array().unwrap();
        assert!(errs[0].as_str().unwrap().starts_with("line 2"), "{errs:?}");
        assert!(errs[1].as_str().unwrap().starts_with("line 3"), "{errs:?}");
        let stored = store.metric_names().await.unwrap();
        assert_eq!(stored.is_empty(), dry_run);
    }

    // A KairosDB write body (JSON array), and an import with nothing valid.
    let (id, d) = jobs.new_id().unwrap();
    std::fs::write(d.join(UPLOAD), r#" [{"name":"k","tags":{"a":"b"},"timestamp":5,"value":1}]"#).unwrap();
    jobs.submit_with_id(id.clone(), JobSpec::Import(ImportSpec::default()), "admin").await.unwrap();
    assert_eq!(finish(&jobs, &id).await.summary.unwrap()["points"], 1);
    let (id, d) = jobs.new_id().unwrap();
    std::fs::write(d.join(UPLOAD), "metric,timestamp,value\nm,x,1\n").unwrap();
    jobs.submit_with_id(id.clone(), JobSpec::Import(ImportSpec::default()), "admin").await.unwrap();
    let job = finish(&jobs, &id).await;
    assert_eq!(job.status, Status::Failed);
    assert!(job.error.unwrap().contains("row 2"));

    // No upload, no job.
    let (id, _) = jobs.new_id().unwrap();
    assert!(jobs.submit_with_id(id, JobSpec::Import(ImportSpec::default()), "admin").await.is_err());
}

#[tokio::test]
async fn cancel_delete_and_files() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = JobsConfig::new(dir.path());
    cfg.points_per_sec = 1; // every window sleeps
    let jobs = Jobs::open(
        sample().await,
        Arc::new(MemorySecretStore::default()),
        Arc::new(MemorySecretStore::default()),
        None,
        cfg,
    )
    .await
    .unwrap();
    let spec = ExportSpec {
        metrics: vec!["*".into()],
        tags: Default::default(),
        start: T0,
        end: Some(T0 + 30 * DAY),
        format: Format::Jsonl,
        compression: Compression::Zstd,
        ..Default::default()
    };
    let job = jobs.submit(JobSpec::Export(spec), "api_key:1").await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(jobs.cancel(&job.id));
    let done = finish(&jobs, &job.id).await;
    assert_eq!(done.status, Status::Cancelled);
    assert!(!dir.path().join(&job.id).exists(), "cancelled job leaves no files");
    assert!(!jobs.cancel(&job.id));
    assert!(jobs.file(&job.id, "data.jsonl.zst").is_none());
    assert!(jobs.file(&job.id, "../x").is_none());
    assert!(jobs.delete(&job.id).await.unwrap());
    assert!(jobs.get(&job.id).is_none());
    assert!(!jobs.delete(&job.id).await.unwrap());
}

#[tokio::test]
async fn records_survive_restart_and_expire() {
    let dir = tempfile::tempdir().unwrap();
    let records: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let open = |retention: Duration| {
        let records = records.clone();
        let dir = dir.path().to_path_buf();
        async move {
            let mut cfg = JobsConfig::new(dir);
            cfg.points_per_sec = 0;
            cfg.retention = retention;
            Jobs::open(sample().await, records, Arc::new(MemorySecretStore::default()), None, cfg).await.unwrap()
        }
    };
    let jobs = open(Duration::from_secs(3600)).await;
    let spec = ExportSpec {
        metrics: vec!["other".into()],
        tags: Default::default(),
        start: T0,
        end: Some(T0),
        format: Format::Csv,
        compression: Compression::None,
        ..Default::default()
    };
    let job = jobs.submit(JobSpec::Export(spec.clone()), "admin").await.unwrap();
    finish(&jobs, &job.id).await;

    // A job left "running" by a crash starts again on open.
    let mut stuck = jobs.get(&job.id).unwrap();
    stuck.id = "feedfacefeedface".into();
    stuck.status = Status::Running;
    stuck.files.clear();
    records.put("job/feedfacefeedface", &serde_json::to_string(&stuck).unwrap()).await.unwrap();

    let jobs = open(Duration::ZERO).await;
    assert_eq!(jobs.get(&job.id).unwrap().status, Status::Succeeded);
    let rerun = finish(&jobs, "feedfacefeedface").await;
    assert_eq!(rerun.status, Status::Succeeded, "{:?}", rerun.error);
    assert_eq!(rerun.summary.unwrap()["points"], 1);

    // Expired (retention 0) jobs are swept with their files.
    tokio::time::sleep(Duration::from_millis(5)).await;
    jobs.sweep().await;
    assert!(jobs.list().iter().all(|j| j.id != "feedfacefeedface"));
    assert!(!dir.path().join("feedfacefeedface").exists());
    assert!(records.list().await.unwrap().iter().all(|(k, _)| k != "job/feedfacefeedface"));
}

#[tokio::test]
async fn config_backup_and_restore() {
    let dir = tempfile::tempdir().unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    secrets.put("admin", "hash-1").await.unwrap();
    secrets.put("apikey/a", "key-a").await.unwrap();
    let jobs = Jobs::open(
        sample().await,
        Arc::new(MemorySecretStore::default()),
        secrets.clone(),
        Some("[http]\nlisten = \"0.0.0.0:8080\"\n".into()),
        JobsConfig::new(dir.path()),
    )
    .await
    .unwrap();

    let short = backup::BackupSpec { passphrase: "short".into(), include_config: true };
    assert!(matches!(jobs.submit(JobSpec::ConfigBackup(short), "admin").await, Err(SubmitError::Invalid(_))));

    let pass = "correct horse battery";
    let spec = backup::BackupSpec { passphrase: pass.into(), include_config: true };
    let job = jobs.submit(JobSpec::ConfigBackup(spec), "admin").await.unwrap();
    assert!(!serde_json::to_string(&job).unwrap().contains(pass), "passphrase never serialized");
    let job = finish(&jobs, &job.id).await;
    assert_eq!(job.status, Status::Succeeded, "{:?}", job.error);
    let file = std::fs::read(jobs.file(&job.id, &job.files[0].name).unwrap()).unwrap();
    assert!(!String::from_utf8_lossy(&file).contains("hash-1"), "file is encrypted");

    // Change things, then compare and restore.
    secrets.put("admin", "hash-2").await.unwrap();
    secrets.delete("apikey/a").await.unwrap();
    secrets.put("apikey/b", "key-b").await.unwrap();
    assert!(matches!(
        backup::restore(secrets.as_ref(), &file, "wrong passphrase!", false).await,
        Err(SubmitError::Invalid(_))
    ));
    assert!(backup::restore(secrets.as_ref(), b"junk", pass, false).await.is_err());
    let diff = backup::restore(secrets.as_ref(), &file, pass, false).await.unwrap();
    assert_eq!(
        (diff.added.clone(), diff.changed.clone(), diff.removed.clone()),
        (vec!["apikey/a".to_string()], vec!["admin".to_string()], vec!["apikey/b".to_string()])
    );
    assert!(diff.config.as_deref().unwrap().contains("listen"));
    assert!(!diff.applied);
    assert_eq!(secrets.list().await.unwrap().len(), 2, "a preview changes nothing");
    let done = backup::restore(secrets.as_ref(), &file, pass, true).await.unwrap();
    assert!(done.applied);
    let mut now = secrets.list().await.unwrap();
    now.sort();
    assert_eq!(now, vec![("admin".into(), "hash-1".into()), ("apikey/a".into(), "key-a".into())]);
}

#[tokio::test]
async fn schedules() {
    use crate::schedule::{NewSchedule, ScheduledJob};
    let dir = tempfile::tempdir().unwrap();
    let records: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let open = || {
        let (records, secrets, dir) = (records.clone(), secrets.clone(), dir.path().to_path_buf());
        async move {
            let mut cfg = JobsConfig::new(dir);
            cfg.points_per_sec = 0;
            Jobs::open(sample().await, records, secrets, None, cfg).await.unwrap()
        }
    };
    let jobs = open().await;
    let export = ScheduledJob::Export {
        events: vec![],
        metrics: vec!["boiler.*".into()],
        tags: Default::default(),
        lookback_hours: 24,
        format: Format::Csv,
        compression: Compression::None,
        passphrase: String::new(),
        encrypted: false,
    };
    let bad = NewSchedule { name: " ".into(), job: export.clone(), every_hours: 24, first_run: None };
    assert!(jobs.create_schedule(bad, "admin").await.is_err());
    let bad = NewSchedule { name: "x".into(), job: export.clone(), every_hours: 0, first_run: None };
    assert!(jobs.create_schedule(bad, "admin").await.is_err());

    let s = jobs
        .create_schedule(
            NewSchedule { name: "daily".into(), job: export, every_hours: 24, first_run: Some(0) },
            "admin",
        )
        .await
        .unwrap();
    let pass = "nightly backup passphrase";
    let b = jobs
        .create_schedule(
            NewSchedule {
                name: "backup".into(),
                job: ScheduledJob::ConfigBackup { passphrase: pass.into(), include_config: false },
                every_hours: 24,
                first_run: None,
            },
            "admin",
        )
        .await
        .unwrap();
    assert!(!serde_json::to_string(&b).unwrap().contains(pass));
    assert!(records.list().await.unwrap().iter().all(|(_, v)| !v.contains(pass)), "passphrase not in job table");

    // Due now: runs once and moves past now, skipping missed runs.
    let now = now_ms();
    jobs.run_due(now).await;
    let after = jobs.schedule(&s.id).unwrap();
    assert!(after.next_run > now && after.next_run <= now + 24 * 3600 * 1000);
    let job = finish(&jobs, after.last_job.as_deref().unwrap()).await;
    assert_eq!(job.status, Status::Succeeded, "{:?}", job.error);
    assert_eq!(job.owner, "admin");
    assert!(jobs.schedule(&b.id).unwrap().last_run.is_none(), "not due yet");

    // Run now uses the stored passphrase; the file opens with it.
    let j = jobs.run_schedule(&b.id).await.unwrap();
    let j = finish(&jobs, &j.id).await;
    assert_eq!(j.status, Status::Succeeded, "{:?}", j.error);
    let file = std::fs::read(jobs.file(&j.id, &j.files[0].name).unwrap()).unwrap();
    assert!(backup::restore(secrets.as_ref(), &file, pass, false).await.is_ok());

    // Schedules survive a restart; deleting removes the stored passphrase.
    let jobs = open().await;
    assert_eq!(jobs.schedules().len(), 2);
    assert!(jobs.delete_schedule(&b.id).await.unwrap());
    assert!(secrets.list().await.unwrap().iter().all(|(k, _)| !k.starts_with("schedule-secret/")));
    assert_eq!(open().await.schedules().len(), 1);
}

/// A KairosDB keyspace in memory: two metrics, one with a string row.
struct FakeKairosDb;

#[async_trait::async_trait]
impl kairosdb::KairosDbConnect for FakeKairosDb {
    async fn connect(&self, cps: &[String], ks: &str) -> Result<Box<dyn kairosdb::KairosDbSource>> {
        assert!(cps.is_empty() && ks == "kairosdb");
        Ok(Box::new(FakeKairosDb))
    }
}

#[async_trait::async_trait]
impl kairosdb::KairosDbSource for FakeKairosDb {
    async fn metric_names(&self) -> Result<Vec<String>> {
        Ok(vec!["plant.flow".into(), "plant.state".into(), "zz.other".into()])
    }
    async fn series(&self, metric: &str, start: i64, end: i64) -> Result<Vec<kairosdb::SourceSeries>> {
        let row = |rt: i64, dt: &str, h: &str| kairosdb::SourceSeries {
            metric: metric.into(),
            row_time: rt,
            data_type: dt.into(),
            tags: tags(&[("host", h)]),
        };
        let all = match metric {
            "plant.flow" => {
                vec![row(0, "kairos_double", "a"), row(0, "kairos_long", "b"), row(1000, "kairos_double", "a")]
            }
            "plant.state" => vec![row(0, "kairos_string", "a")],
            _ => vec![row(0, "kairos_long", "z")],
        };
        Ok(all.into_iter().filter(|r| r.row_time <= end && r.row_time + 1000 > start).collect())
    }
    fn supported(&self, dt: &str) -> bool {
        dt != "kairos_string"
    }
    async fn read(&self, s: &kairosdb::SourceSeries, start: i64, end: i64) -> Result<(WriteBatch, u64)> {
        let v = |i: i64| if s.data_type == "kairos_long" { Value::Long(i) } else { Value::Double(i as f64 + 0.5) };
        let points =
            (0..10).map(|i| Point::new(s.row_time + i * 100, v(i))).filter(|p| p.ts >= start && p.ts <= end).collect();
        Ok((WriteBatch { name: s.metric.clone(), tags: s.tags.clone(), points }, 1))
    }
}

#[tokio::test]
async fn import_from_kairosdb() {
    let dir = tempfile::tempdir().unwrap();
    let store: Arc<dyn Storage> = Arc::new(MemoryStore::new());
    let jobs = jobs_on(store.clone(), dir.path()).await;
    let spec = |json: serde_json::Value| -> JobSpec { serde_json::from_value(json).unwrap() };
    // Without a Cassandra backend the job is refused up front.
    let r = jobs.submit(spec(serde_json::json!({"type": "import_kairosdb"})), "admin").await;
    assert!(matches!(r, Err(SubmitError::Invalid(m)) if m.contains("Cassandra")));
    jobs.set_kairosdb(Arc::new(FakeKairosDb));
    let bad = jobs.submit(spec(serde_json::json!({"type": "import_kairosdb", "keyspace": "x;drop"})), "admin").await;
    assert!(matches!(bad, Err(SubmitError::Invalid(_))));

    // A dry run counts and writes nothing.
    let dry = serde_json::json!({"type": "import_kairosdb", "metric_prefix": "plant.", "dry_run": true});
    let j = finish(&jobs, &jobs.submit(spec(dry), "admin").await.unwrap().id).await;
    assert_eq!(j.status, Status::Succeeded, "{j:?}");
    assert_eq!(j.summary.as_ref().unwrap()["points"], 30);
    assert!(store.metric_names().await.unwrap().is_empty());

    let go = serde_json::json!({"type": "import_kairosdb", "metric_prefix": "plant.", "start": 300, "end": 1200,
                                "rename_prefix": "old."});
    let j = finish(&jobs, &jobs.submit(spec(go), "admin").await.unwrap().id).await;
    assert_eq!(j.status, Status::Succeeded, "{j:?}");
    let s = j.summary.unwrap();
    // Rows 0 (two series, points 300..900) and 1000 (points 1000..1200).
    assert_eq!(s["points"], 7 + 7 + 3);
    assert_eq!(s["metrics"], 1);
    assert_eq!(
        (s["skipped_rows"].as_u64(), s["skipped_types"].clone()),
        (Some(1), serde_json::json!(["kairos_string"]))
    );
    assert_eq!(s["unreadable_values"], 3, "one per row read; the string row is not read");
    assert_eq!(store.metric_names().await.unwrap(), vec!["old.plant.flow".to_string()]);
    let got = store.scan("old.plant.flow", 0, i64::MAX / 2, &TagFilter::all().with("host", &["a"])).await.unwrap();
    let ts: Vec<i64> = got[0].points.iter().map(|p| p.ts).collect();
    assert_eq!(ts, vec![300, 400, 500, 600, 700, 800, 900, 1000, 1100, 1200]);
    assert_eq!(got[0].points[0].value, Value::Double(3.5));
    let b = store.scan("old.plant.flow", 0, i64::MAX / 2, &TagFilter::all().with("host", &["b"])).await.unwrap();
    assert_eq!(b[0].points[0].value, Value::Long(3));
}

async fn read_body(jobs: &Jobs, id: &str, name: &str) -> Vec<u8> {
    use futures::TryStreamExt;
    match jobs.open_file(id, name).await.unwrap().expect("file exists") {
        FileBody::Local(p) => std::fs::read(p).unwrap(),
        FileBody::Remote { size, stream } => {
            let parts: Vec<bytes::Bytes> = stream.try_collect().await.unwrap();
            let b = parts.concat();
            assert_eq!(b.len() as u64, size);
            b
        }
    }
}

#[tokio::test]
async fn encrypted_export_in_object_storage_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let bucket = dir.path().join("bucket");
    let src = sample().await;
    let mut cfg = JobsConfig::new(dir.path().join("a"));
    cfg.points_per_sec = 0;
    cfg.storage = Some(storage::StorageConfig::new(bucket.to_string_lossy()));
    let jobs = Jobs::open(
        src.clone(),
        Arc::new(MemorySecretStore::default()),
        Arc::new(MemorySecretStore::default()),
        None,
        cfg,
    )
    .await
    .unwrap();
    assert!(jobs.test_storage().await.unwrap().ok);

    let pass = "export passphrase 42";
    let short = ExportSpec { metrics: vec!["boiler.*".into()], passphrase: "short".into(), ..Default::default() };
    assert!(matches!(jobs.submit(JobSpec::Export(short), "admin").await, Err(SubmitError::Invalid(_))));
    let spec = ExportSpec {
        metrics: vec!["boiler.*".into()],
        start: T0 - DAY,
        end: Some(T0 + 3 * DAY),
        format: Format::Csv,
        compression: Compression::Zstd,
        passphrase: pass.into(),
        ..Default::default()
    };
    let job = jobs.submit(JobSpec::Export(spec), "admin").await.unwrap();
    assert!(!serde_json::to_string(&job).unwrap().contains(pass), "passphrase never returned");
    let job = finish(&jobs, &job.id).await;
    assert_eq!(job.status, Status::Succeeded, "{:?}", job.error);
    assert_eq!(job.location.as_deref(), Some(bucket.to_string_lossy().as_ref()));
    let names: Vec<&str> = job.files.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["data.csv.zst.kxenc", "manifest.json.kxenc"]);
    // Moved off the local job directory, into the bucket.
    assert!(jobs.file(&job.id, "data.csv.zst.kxenc").is_none());
    let data = read_body(&jobs, &job.id, "data.csv.zst.kxenc").await;
    assert!(crypt::is_encrypted(&data));
    assert_eq!(std::fs::read(bucket.join(&job.id).join("data.csv.zst.kxenc")).unwrap(), data);
    let manifest = read_body(&jobs, &job.id, "manifest.json.kxenc").await;
    assert!(crypt::is_encrypted(&manifest) && !String::from_utf8_lossy(&manifest).contains("boiler"));

    // Upload import: missing and wrong passphrases are refused at submit.
    let dst: Arc<dyn Storage> = Arc::new(MemoryStore::new());
    let jobs2 = jobs_on(dst.clone(), &dir.path().join("b")).await;
    for (p, want) in [("", "encrypted; give the passphrase"), ("wrong passphrase!!", crypt::WRONG_PASSPHRASE)] {
        let (id, d) = jobs2.new_id().unwrap();
        std::fs::write(d.join(UPLOAD), &data).unwrap();
        let spec = ImportSpec { passphrase: p.into(), ..Default::default() };
        match jobs2.submit_with_id(id, JobSpec::Import(spec), "admin").await {
            Err(SubmitError::Invalid(m)) => assert!(m.contains(want), "{m}"),
            other => panic!("expected refusal, got {:?}", other.map(|j| j.id)),
        }
    }
    let (id, d) = jobs2.new_id().unwrap();
    std::fs::write(d.join(UPLOAD), &data).unwrap();
    let spec = ImportSpec { passphrase: pass.into(), ..Default::default() };
    let j = jobs2.submit_with_id(id.clone(), JobSpec::Import(spec), "admin").await.unwrap();
    assert!(j.spec.needs_secret());
    let j = finish(&jobs2, &id).await;
    assert_eq!(j.status, Status::Succeeded, "{:?}", j.error);
    assert_eq!(j.summary.as_ref().unwrap()["points"], 5, "{:?}", j.summary);
    let mut want = dump(&src).await;
    want.retain(|(m, ..)| m.starts_with("boiler."));
    assert_eq!(dump(&dst).await, want);

    // Import straight from the bucket, by name; a wrong passphrase fails the job.
    let source = format!("{}/data.csv.zst.kxenc", job.id);
    let bad =
        ImportSpec { source: Some(source.clone()), passphrase: "not the passphrase".into(), ..Default::default() };
    let b = jobs.submit(JobSpec::Import(bad), "admin").await.unwrap();
    let b = finish(&jobs, &b.id).await;
    assert_eq!(b.status, Status::Failed);
    assert!(b.error.as_deref().unwrap_or_default().contains(crypt::WRONG_PASSPHRASE), "{:?}", b.error);
    let dry = ImportSpec { source: Some(source), passphrase: pass.into(), dry_run: true, ..Default::default() };
    let r = jobs.submit(JobSpec::Import(dry), "admin").await.unwrap();
    let r = finish(&jobs, &r.id).await;
    assert_eq!(r.status, Status::Succeeded, "{:?}", r.error);
    assert_eq!(r.summary.as_ref().unwrap()["points"], 5);
    let none = ImportSpec { source: Some("nope/x.csv".into()), ..Default::default() };
    let n = jobs.submit(JobSpec::Import(none), "admin").await.unwrap();
    let n = finish(&jobs, &n.id).await;
    assert!(n.error.as_deref().unwrap_or_default().contains("not found"), "{:?}", n.error);
    // Without job storage there is nothing to import from.
    let src_only = ImportSpec { source: Some("a/b".into()), ..Default::default() };
    assert!(matches!(jobs2.submit(JobSpec::Import(src_only), "admin").await, Err(SubmitError::Invalid(_))));

    // Deleting the job deletes its files in the bucket.
    assert!(jobs.delete(&job.id).await.unwrap());
    assert!(!bucket.join(&job.id).join("data.csv.zst.kxenc").exists());
}

#[tokio::test]
async fn encrypted_job_fails_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let records: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let job = Job {
        id: "abc".into(),
        spec: JobSpec::Export(ExportSpec { metrics: vec!["x".into()], encrypted: true, ..Default::default() }),
        status: Status::Running,
        owner: "admin".into(),
        created: now_ms(),
        started: Some(now_ms()),
        finished: None,
        expires: None,
        progress: Progress::default(),
        files: vec![],
        location: None,
        error: None,
        node: None,
        summary: None,
    };
    records.put("job/abc", &serde_json::to_string(&job).unwrap()).await.unwrap();
    let jobs =
        Jobs::open(sample().await, records, Arc::new(MemorySecretStore::default()), None, JobsConfig::new(dir.path()))
            .await
            .unwrap();
    let j = jobs.get("abc").unwrap();
    assert_eq!(j.status, Status::Failed);
    assert!(j.error.unwrap().contains("passphrases are not stored"));
}

#[tokio::test]
async fn bad_storage_location_is_refused_at_open() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = JobsConfig::new(dir.path());
    cfg.storage = Some(storage::StorageConfig::new("ftp://x/y"));
    let e = Jobs::open(
        sample().await,
        Arc::new(MemorySecretStore::default()),
        Arc::new(MemorySecretStore::default()),
        None,
        cfg,
    )
    .await
    .err()
    .unwrap();
    assert!(e.to_string().contains("job storage: unknown storage type"), "{e}");
}

/// Compressing stored data leaves exactly what the rule would have stored
/// on ingest, series by series (a series with more tags is its own series),
/// across day windows; a dry run deletes nothing.
#[tokio::test]
async fn compress_existing_data() {
    use crate::compress::CompressSpec;
    use kairox_ingest::compression::{Compressor, Mode, Rule};
    let store: Arc<dyn Storage> = Arc::new(MemoryStore::new());
    let series = [tags(&[("site", "p1")]), tags(&[("site", "p1"), ("line", "2")]), tags(&[("site", "p9")])];
    let mut original = vec![];
    for (i, t) in series.iter().enumerate() {
        // Three days, a point a minute: flat stretches, steps and a ramp.
        let points: Vec<Point> = (0..3 * 24 * 60)
            .map(|m: i64| {
                let v = match (m / 90 + i as i64) % 4 {
                    0 => 10.0,
                    1 => 10.2 + (m % 3) as f64 * 0.1,
                    2 => 20.0 + (m % 90) as f64,
                    _ => 5.0,
                };
                Point::new(T0 + m * 60_000, Value::Double(v))
            })
            .collect();
        original.push(points.clone());
        store.write(vec![WriteBatch { name: "line.speed".into(), tags: t.clone(), points }]).await.unwrap();
    }
    let rule =
        Rule { metric: "*".into(), mode: Mode::Deadband, deviation: 0.5, max_interval_ms: 0, note: String::new() };
    let expected = |pts: &[Point], t: &Tags| -> Vec<i64> {
        let c = Compressor::new(usize::MAX);
        c.set_rules(std::slice::from_ref(&rule));
        let mut b = vec![WriteBatch { name: "line.speed".into(), tags: t.clone(), points: pts.to_vec() }];
        c.apply(&mut b, 0);
        let mut ts: Vec<i64> = b.into_iter().chain(c.flush_all()).flat_map(|b| b.points).map(|p| p.ts).collect();
        ts.sort_unstable();
        // Points after the last kept one stay: newer data may follow.
        let last = *ts.last().unwrap();
        ts.extend(pts.iter().map(|p| p.ts).filter(|&t| t > last));
        ts
    };
    let stored = |s: Arc<dyn Storage>, t: Tags| async move {
        let f = TagFilter { tags: t.iter().map(|(k, v)| (k.clone(), vec![v.clone()])).collect() };
        s.scan("line.speed", 0, i64::MAX, &f)
            .await
            .unwrap()
            .into_iter()
            .find(|x| x.tags == t)
            .unwrap()
            .points
            .into_iter()
            .map(|p| p.ts)
            .collect::<Vec<_>>()
    };
    let dir = tempfile::tempdir().unwrap();
    let jobs = jobs_on(store.clone(), dir.path()).await;
    let spec = |dry_run| CompressSpec {
        metrics: vec!["line.*".into()],
        tags: [("site".to_string(), vec!["p1".to_string()])].into(),
        start: T0,
        end: Some(T0 + 3 * DAY),
        rule: rule.clone(),
        dry_run,
    };
    let job = jobs.submit(JobSpec::Compress(spec(true)), "admin").await.unwrap();
    let j = finish(&jobs, &job.id).await;
    assert_eq!(j.status, Status::Succeeded, "{j:?}");
    assert_eq!(stored(store.clone(), series[0].clone()).await.len(), original[0].len(), "a dry run deletes nothing");
    let would = j.summary.as_ref().unwrap()["deleted"].as_u64().unwrap();
    assert!(would > 0);

    let job = jobs.submit(JobSpec::Compress(spec(false)), "admin").await.unwrap();
    let j = finish(&jobs, &job.id).await;
    assert_eq!(j.status, Status::Succeeded, "{j:?}");
    assert_eq!(j.summary.as_ref().unwrap()["deleted"].as_u64().unwrap(), would);
    for i in 0..2 {
        let want = expected(&original[i], &series[i]);
        assert!(want.len() < original[i].len() / 2, "the rule compresses");
        assert_eq!(stored(store.clone(), series[i].clone()).await, want, "series {i}");
    }
    assert_eq!(stored(store.clone(), series[2].clone()).await.len(), original[2].len(), "other tags untouched");
}

/// Records what a pack job asks for.
#[derive(Default)]
struct FakePacker {
    calls: Mutex<Vec<(String, i64, i64, bool)>>,
}

#[async_trait::async_trait]
impl kairox_storage::BlockPacking for FakePacker {
    async fn pack_parts(&self, _m: &str, _t: &Tags, before: i64) -> Result<Vec<i64>> {
        Ok([0, 1000, 2000].into_iter().filter(|&p| p < before).collect())
    }
    async fn pack_part(
        &self,
        m: &str,
        _t: &Tags,
        part: i64,
        before: i64,
        dry_run: bool,
    ) -> Result<kairox_storage::PackStats> {
        self.calls.lock().unwrap().push((m.to_string(), part, before, dry_run));
        Ok(kairox_storage::PackStats { windows: 1, points: 10, row_bytes: 170, block_bytes: 17, ..Default::default() })
    }
}

#[tokio::test]
async fn pack_blocks_job() {
    let dir = tempfile::tempdir().unwrap();
    let jobs = jobs_on(sample().await, dir.path()).await;
    let spec = |json: serde_json::Value| -> JobSpec { serde_json::from_value(json).unwrap() };
    let r = jobs.submit(spec(serde_json::json!({"type": "pack_blocks"})), "admin").await;
    assert!(matches!(r, Err(SubmitError::Invalid(m)) if m.contains("Cassandra")), "refused without Cassandra");
    let packer = Arc::new(FakePacker::default());
    jobs.set_packer(packer.clone());
    let bad = jobs.submit(spec(serde_json::json!({"type": "pack_blocks", "min_age_hours": 0})), "admin").await;
    assert!(matches!(bad, Err(SubmitError::Invalid(_))));

    let dry = serde_json::json!({"type": "pack_blocks", "metrics": ["boiler.*"], "dry_run": true, "min_age_hours": 2});
    let j = finish(&jobs, &jobs.submit(spec(dry), "admin").await.unwrap().id).await;
    assert_eq!(j.status, Status::Succeeded, "{j:?}");
    let s = j.summary.unwrap();
    assert_eq!((s["series"].as_u64(), s["points"].as_u64()), (Some(2), Some(60)), "{s}");
    assert_eq!(s["ratio"].as_f64(), Some(10.0));
    assert_eq!(j.progress.done, 2);
    let calls = packer.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 6);
    assert!(calls.iter().all(|c| c.0.starts_with("boiler.") && c.3), "{calls:?}");
    let before = calls[0].2;
    assert!((now_ms() - 2 * 3_600_000 - before).abs() < 60_000, "hours older than min_age_hours");
}

/// Tables of JSON rows in memory, keyed by their `k` field.
#[derive(Default)]
struct FakeDb {
    tables: Mutex<BTreeMap<String, BTreeMap<String, String>>>,
    restored: std::sync::atomic::AtomicBool,
}

struct FakeRows(Vec<String>);

#[async_trait::async_trait]
impl kairox_storage::RowReader for FakeRows {
    async fn next_rows(&mut self) -> Result<Option<Vec<String>>> {
        if self.0.is_empty() {
            return Ok(None);
        }
        let n = self.0.len().min(3);
        Ok(Some(self.0.drain(..n).collect()))
    }
}

#[async_trait::async_trait]
impl kairox_storage::Snapshots for FakeDb {
    fn snapshot_source(&self) -> String {
        "fake".into()
    }
    async fn snapshot_tables(&self) -> Result<Vec<String>> {
        Ok(self.tables.lock().unwrap().keys().cloned().collect())
    }
    async fn table_rows(&self, t: &str) -> Result<Box<dyn kairox_storage::RowReader>> {
        Ok(Box::new(FakeRows(self.tables.lock().unwrap()[t].values().cloned().collect())))
    }
    async fn truncate_table(&self, t: &str) -> Result<()> {
        self.tables.lock().unwrap().get_mut(t).unwrap().clear();
        Ok(())
    }
    async fn insert_rows(&self, t: &str, rows: &[String]) -> Result<()> {
        let mut all = self.tables.lock().unwrap();
        for r in rows {
            let k = serde_json::from_str::<serde_json::Value>(r).unwrap()["k"].as_str().unwrap().to_string();
            all.get_mut(t).unwrap().insert(k, r.clone());
        }
        Ok(())
    }
    fn restored(&self) {
        self.restored.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

#[tokio::test]
async fn db_snapshot_and_restore() {
    let dir = tempfile::tempdir().unwrap();
    let jobs = jobs_on(Arc::new(MemoryStore::new()), dir.path()).await;
    let spec = |json: serde_json::Value| -> JobSpec { serde_json::from_value(json).unwrap() };
    let r = jobs.submit(spec(serde_json::json!({"type": "db_snapshot"})), "admin").await;
    assert!(matches!(r, Err(SubmitError::Invalid(m)) if m.contains("Cassandra")));
    let db = Arc::new(FakeDb::default());
    let row = |k: &str, v: i64| serde_json::json!({"k": k, "v": v}).to_string();
    {
        let mut t = db.tables.lock().unwrap();
        t.insert("points".into(), (0..10).map(|i| (format!("p{i}"), row(&format!("p{i}"), i))).collect());
        t.insert("series".into(), [("s".to_string(), row("s", 1))].into());
    }
    jobs.set_snapshots(db.clone());

    let snap =
        finish(&jobs, &jobs.submit(spec(serde_json::json!({"type": "db_snapshot"})), "admin").await.unwrap().id).await;
    assert_eq!(snap.status, Status::Succeeded, "{snap:?}");
    assert_eq!(snap.summary.as_ref().unwrap()["rows"], 11);
    assert!(snap.files[0].name.ends_with(".kxsnap"));
    let days = (snap.expires.unwrap() - now_ms()) / 86_400_000;
    assert!((29..=30).contains(&days), "kept 30 days by default");
    let forever = jobs.submit(spec(serde_json::json!({"type": "db_snapshot", "keep_days": 0})), "admin").await;
    assert_eq!(finish(&jobs, &forever.unwrap().id).await.expires, None, "kept until deleted");

    // Change the data after the snapshot.
    {
        let mut t = db.tables.lock().unwrap();
        let p = t.get_mut("points").unwrap();
        p.insert("p0".into(), row("p0", 99));
        p.remove("p1");
        p.insert("new".into(), row("new", 7));
    }
    let restore = |extra: serde_json::Value| {
        let mut j = serde_json::json!({"type": "db_restore", "snapshot": snap.id});
        j.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        spec(j)
    };
    let r = jobs.submit(restore(serde_json::json!({})), "admin").await;
    assert!(matches!(r, Err(SubmitError::Invalid(m)) if m.contains("RESTORE")), "needs confirmation");
    let r = jobs.submit(spec(serde_json::json!({"type": "db_restore", "snapshot": "nope", "dry_run": true})), "admin");
    assert!(matches!(r.await, Err(SubmitError::Invalid(_))));

    let dry =
        finish(&jobs, &jobs.submit(restore(serde_json::json!({"dry_run": true})), "admin").await.unwrap().id).await;
    assert_eq!(dry.status, Status::Succeeded, "{dry:?}");
    assert_eq!(dry.summary.as_ref().unwrap()["rows"], 11);
    assert_eq!(db.tables.lock().unwrap()["points"]["p0"], row("p0", 99), "a dry run writes nothing");

    let merge = jobs.submit(restore(serde_json::json!({"confirm": "RESTORE"})), "admin").await.unwrap();
    assert_eq!(finish(&jobs, &merge.id).await.status, Status::Succeeded);
    {
        let t = db.tables.lock().unwrap();
        assert_eq!(t["points"]["p0"], row("p0", 0));
        assert_eq!(t["points"]["p1"], row("p1", 1));
        assert!(t["points"].contains_key("new"), "merge keeps newer rows");
    }
    assert!(db.restored.load(std::sync::atomic::Ordering::Relaxed));
    let replace = jobs.submit(restore(serde_json::json!({"confirm": "RESTORE", "mode": "replace"})), "admin");
    assert_eq!(finish(&jobs, &replace.await.unwrap().id).await.status, Status::Succeeded);
    assert!(!db.tables.lock().unwrap()["points"].contains_key("new"), "replace is exactly the snapshot");
    assert_eq!(db.tables.lock().unwrap()["points"].len(), 10);

    // A damaged file is refused before anything is written.
    let path = jobs.file(&snap.id, &snap.files[0].name).unwrap();
    let full = std::fs::read(&path).unwrap();
    std::fs::write(&path, &full[..full.len() / 2]).unwrap();
    db.tables.lock().unwrap().get_mut("points").unwrap().insert("p0".into(), row("p0", 42));
    let bad = jobs.submit(restore(serde_json::json!({"confirm": "RESTORE", "mode": "replace"})), "admin");
    let j = finish(&jobs, &bad.await.unwrap().id).await;
    assert_eq!(j.status, Status::Failed);
    assert!(j.error.unwrap().contains("damaged"));
    assert_eq!(db.tables.lock().unwrap()["points"]["p0"], row("p0", 42), "nothing touched");
}

/// Field report: job files on local disk download only from the node
/// that ran the job. Every node lists the finished jobs (records are
/// shared) and names the node holding the files.
#[tokio::test]
async fn other_nodes_list_finished_jobs_and_name_the_holder() {
    let records: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let open = |dir: &Path| {
        let mut cfg = JobsConfig::new(dir);
        cfg.points_per_sec = 0;
        Jobs::open(sample_sync(), records.clone(), Arc::new(MemorySecretStore::default()), None, cfg)
    };
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let a = open(da.path()).await.unwrap();
    let b = open(db.path()).await.unwrap();
    a.set_node("node-a");
    b.set_node("node-b");
    let spec = JobSpec::Export(ExportSpec { metrics: vec!["*".into()], ..Default::default() });
    let job = finish(&a, &a.submit(spec, "admin").await.unwrap().id).await;
    assert_eq!(job.status, Status::Succeeded, "{job:?}");
    assert_eq!(job.node.as_deref(), Some("node-a"));
    assert!(b.get(&job.id).is_none());
    b.refresh().await;
    let seen = b.get(&job.id).expect("listed on node b");
    assert_eq!(b.held_elsewhere(&seen).as_deref(), Some("node-a"));
    assert_eq!(a.held_elsewhere(&job), None);
    assert!(b.open_file(&job.id, &job.files[0].name).await.unwrap().is_none(), "not on b's disk");
    assert!(a.open_file(&job.id, &job.files[0].name).await.unwrap().is_some());
    // Deleted on a: gone from b's list too.
    a.delete(&job.id).await.unwrap();
    b.refresh().await;
    assert!(b.get(&job.id).is_none());
}

fn sample_sync() -> Arc<dyn Storage> {
    Arc::new(MemoryStore::new())
}

/// Two nodes on one job table.
async fn node_on(records: &Arc<dyn SecretStore>, store: Arc<dyn Storage>, dir: &Path) -> Jobs {
    let mut cfg = JobsConfig::new(dir.to_path_buf());
    cfg.points_per_sec = 0;
    let jobs = Jobs::open(store, records.clone(), Arc::new(MemorySecretStore::default()), None, cfg).await.unwrap();
    jobs.set_packer(Arc::new(FakePacker::default()));
    jobs
}

#[tokio::test]
async fn new_installation_compresses_daily() {
    let (d1, d2) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let records: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let empty: Arc<dyn Storage> = Arc::new(MemoryStore::new());
    let (a, b) = (node_on(&records, empty.clone(), d1.path()).await, node_on(&records, empty, d2.path()).await);
    assert_eq!(a.daily_compression().map(|d| d.on), Some(false));
    a.compress_by_default().await;
    b.compress_by_default().await;
    b.refresh().await;
    for n in [&a, &b] {
        let all = n.schedules();
        assert_eq!(all.len(), 1, "one schedule for the whole cluster");
        assert!(all[0].enabled && all[0].every_hours == 24 && all[0].next_run > now_ms());
        assert_eq!(n.daily_compression().map(|d| (d.on, d.failed)), Some((true, false)));
    }
    let id = a.schedules()[0].id.clone();

    // Turned off on one node: the other does not run it, nor turn it on again.
    assert!(!b.set_schedule_enabled(&id, false).await.unwrap().unwrap().enabled);
    let ran = a.run_schedule(&id).await.unwrap();
    finish(&a, &ran.id).await;
    a.refresh().await;
    assert!(!a.schedules()[0].enabled, "a run does not undo the pause");
    let later = now_ms() + 100 * 3_600_000;
    a.run_due(later).await;
    assert_eq!(a.schedules()[0].last_job.as_deref(), Some(ran.id.as_str()), "paused: nothing started");
    assert_eq!(a.daily_compression().map(|d| d.on), Some(false));

    // On again, and due: it runs.
    a.set_schedule_enabled(&id, true).await.unwrap();
    a.run_due(later).await;
    let s = a.schedule(&id).unwrap();
    assert!(s.next_run > later && s.last_job.as_deref() != Some(ran.id.as_str()));
    finish(&a, s.last_job.as_deref().unwrap()).await;

    // Deleted on one node: gone on the other, and it stays gone.
    assert!(b.delete_schedule(&id).await.unwrap());
    a.refresh().await;
    assert!(a.schedules().is_empty());
    a.compress_by_default().await;
    let again = node_on(&records, Arc::new(MemoryStore::new()), d1.path()).await;
    again.compress_by_default().await;
    assert!(a.schedules().is_empty() && again.schedules().is_empty());
    assert!(a.set_schedule_enabled(&id, true).await.unwrap().is_none());
}

#[tokio::test]
async fn existing_installation_keeps_its_schedules() {
    // Data, and no schedule.
    let dir = tempfile::tempdir().unwrap();
    let records: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let jobs = node_on(&records, sample().await, dir.path()).await;
    jobs.compress_by_default().await;
    assert!(jobs.schedules().is_empty());
    // Emptied later: still not a new installation.
    let jobs = node_on(&records, Arc::new(MemoryStore::new()), dir.path()).await;
    jobs.compress_by_default().await;
    assert!(jobs.schedules().is_empty());

    // A schedule record from an older version has no `enabled`: it runs.
    let old = r#"{"id":"x","name":"n","job":{"type":"pack_blocks"},"every_hours":24,"next_run":1,"owner":"admin","created":1,"last_run":null,"last_job":null,"last_error":null}"#;
    records.put("schedule/x", old).await.unwrap();
    jobs.refresh().await;
    assert!(jobs.schedule("x").unwrap().enabled);
    assert_eq!(jobs.daily_compression().map(|d| d.on), Some(true));
}

#[tokio::test]
async fn every_data_type_survives_export_and_import() {
    use kairox_core::{Array, DataType};
    use kairox_storage::type_locks::TypeLocks;
    let array = |a: Array| Value::Array(a.into());
    let points = vec![
        Point::new(T0, array(Array::Long(vec![1, -2, 3]))),
        Point::with_quality(T0 + 1, array(Array::Double(vec![1.0, 2.5])), Quality::Bad).at_server(Some(T0 + 9)),
        Point::new(T0 + 2, Value::text("RUNNING")),
        Point::new(T0 + 3, Value::Bool(true)),
        Point::new(T0 + 4, Value::Double(5.0)),
    ];
    for format in [Format::Jsonl, Format::Csv, Format::Parquet] {
        let dir = tempfile::tempdir().unwrap();
        let src: Arc<dyn Storage> = Arc::new(MemoryStore::new());
        let batch = WriteBatch { name: "mixed".into(), tags: tags(&[("site", "p1")]), points: points.clone() };
        src.write(vec![batch]).await.unwrap();
        let jobs = jobs_on(src.clone(), dir.path()).await;
        let spec = ExportSpec {
            metrics: vec!["mixed".into()],
            start: T0 - DAY,
            end: Some(T0 + DAY),
            format,
            ..Default::default()
        };
        let job = jobs.submit(JobSpec::Export(spec), "admin").await.unwrap();
        let job = finish(&jobs, &job.id).await;
        assert_eq!(job.status, Status::Succeeded, "{:?}", job.error);
        let data = jobs.file(&job.id, &job.files[0].name).unwrap();

        for locked in [false, true] {
            let dst: Arc<dyn Storage> = Arc::new(MemoryStore::new());
            let to = jobs_on(dst.clone(), &dir.path().join(format!("dst-{locked}"))).await;
            if locked {
                let l = TypeLocks::new(dst.clone());
                l.store_lock("mixed", DataType::Array).await.unwrap();
                to.set_type_locks(Arc::new(l));
            }
            let (id, d) = to.new_id().unwrap();
            std::fs::copy(&data, d.join(UPLOAD)).unwrap();
            to.submit_with_id(id.clone(), JobSpec::Import(ImportSpec::default()), "admin").await.unwrap();
            let job = finish(&to, &id).await;
            assert_eq!(job.status, Status::Succeeded, "{:?}", job.error);
            let n = if locked { 2 } else { 5 };
            assert_eq!(dump(&dst).await[0].2, points[..n], "{format:?} locked: {locked}");
            assert_eq!(job.summary.as_ref().unwrap()["rejected"], 5 - n, "{:?}", job.summary);
        }
    }
}

/// Events in memory, by stream; pages of two.
#[derive(Default)]
struct Shelf {
    rows: Mutex<Vec<J>>,
    /// Refuse the next call as "not now" when over 0.
    away: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl crate::events::EventFiles for Shelf {
    async fn streams(&self) -> Result<Vec<String>> {
        let rows = self.rows.lock().unwrap();
        Ok(rows.iter().map(|r| r["stream"].as_str().unwrap().to_string()).collect())
    }
    async fn export(&self, stream: &str, start: i64, end: i64, after: Option<&str>) -> Result<crate::events::Rows> {
        let skip: usize = after.map_or(0, |a| a.parse().unwrap());
        let rows = self.rows.lock().unwrap();
        let mine =
            |r: &&J| r["stream"] == stream && (start * 1000..end * 1000 + 1000).contains(&r["time"].as_i64().unwrap());
        let all: Vec<J> = rows.iter().filter(mine).cloned().collect();
        let page: Vec<J> = all.iter().skip(skip).take(2).cloned().collect();
        Ok((page, (all.len() > skip + 2).then(|| (skip + 2).to_string())))
    }
    async fn import(&self, rows: &[J], dry_run: bool) -> Result<Vec<(usize, String)>> {
        use std::sync::atomic::Ordering::SeqCst;
        if self.away.swap(0, SeqCst) > 0 {
            return Err(Error::Unavailable("not now".into()));
        }
        let mut refused = vec![];
        for (i, r) in rows.iter().enumerate() {
            if r["severity"].as_i64().unwrap_or(1) > 1000 {
                refused.push((i, "severity must be 1 to 1000".to_string()));
            } else if !dry_run {
                self.rows.lock().unwrap().push(r.clone());
            }
        }
        Ok(refused)
    }
}

/// Five events over two days in `boiler01`, one in `secret`.
fn shelf() -> Shelf {
    let row =
        |s: &str, us: i64| json!({"stream": s, "time": us, "id": us.to_string(), "message": "Set, \"changed\"\n"});
    let t = T0 * 1000;
    let day = DAY * 1000;
    let rows = vec![
        row("boiler01", t),
        row("boiler01", t + 1),
        row("boiler01", t + 2),
        row("boiler01", t + day),
        row("secret", t),
    ];
    Shelf { rows: Mutex::new(rows), ..Default::default() }
}

#[tokio::test]
async fn events_go_out_and_come_back() {
    for (format, compression, pass) in [
        (Format::Jsonl, Compression::Gzip, None),
        (Format::Parquet, Compression::None, None),
        (Format::Csv, Compression::None, Some("a passphrase for tests")),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let jobs = jobs_on(sample().await, dir.path()).await;
        let from = Arc::new(shelf());
        jobs.set_events(from.clone());
        let spec = |metrics: &[&str]| ExportSpec {
            metrics: metrics.iter().map(|m| m.to_string()).collect(),
            events: vec!["boiler*".into(), "nothing".into()],
            start: T0 - DAY,
            end: Some(T0 + DAY),
            format,
            compression,
            passphrase: pass.map(Into::into).unwrap_or_default(),
            ..Default::default()
        };
        // With points: a file of each kind.
        let job = jobs.submit(JobSpec::Export(spec(&["other"])), "admin").await.unwrap();
        let job = finish(&jobs, &job.id).await;
        let s = job.summary.clone().unwrap();
        assert_eq!((job.files.len(), &s["points"], &s["events"]), (3, &json!(1), &json!(4)), "{:?}", job.error);
        // Alone: no empty file of points.
        let job = jobs.submit(JobSpec::Export(spec(&[])), "admin").await.unwrap();
        let job = finish(&jobs, &job.id).await;
        assert_eq!(job.status, Status::Succeeded, "{:?}", job.error);
        assert_eq!(job.files.len(), 2, "{:?}", job.files);
        assert!(job.files[0].name.starts_with("events.jsonl"));
        assert_eq!(job.summary.as_ref().unwrap()["missing"], json!(["nothing"]));
        let file = jobs.file(&job.id, &job.files[0].name).unwrap();

        let jobs2 = jobs_on(Arc::new(MemoryStore::new()), &dir.path().join("dst")).await;
        let to = Arc::new(Shelf { away: 1.into(), ..Default::default() });
        jobs2.set_events(to.clone());
        for dry_run in [true, false] {
            let (id, d) = jobs2.new_id().unwrap();
            std::fs::copy(&file, d.join(UPLOAD)).unwrap();
            let spec =
                ImportSpec { dry_run, passphrase: pass.map(Into::into).unwrap_or_default(), ..Default::default() };
            jobs2.submit_with_id(id.clone(), JobSpec::Import(spec), "admin").await.unwrap();
            let job = finish(&jobs2, &id).await;
            assert_eq!(job.status, Status::Succeeded, "{:?}", job.error);
            assert_eq!(job.summary.unwrap()["events"], 4);
            if dry_run {
                assert!(to.rows.lock().unwrap().is_empty(), "a check saves nothing");
            }
        }
        assert_eq!(*to.rows.lock().unwrap(), from.rows.lock().unwrap()[..4]);
    }
}

#[tokio::test]
async fn an_import_says_which_events_are_wrong() {
    let dir = tempfile::tempdir().unwrap();
    let store: Arc<dyn Storage> = Arc::new(MemoryStore::new());
    let text = format!(
        "{}\n{}\n{}\n",
        json!({"stream": "a", "time": 1, "severity": 5}),
        json!({"stream": "a", "time": 2, "severity": 5000}),
        json!({"name": "m", "tags": {"h": "x"}, "datapoints": [[T0, 1]]}),
    );
    let run = async |jobs: &Jobs| {
        let (id, d) = jobs.new_id().unwrap();
        std::fs::write(d.join(UPLOAD), &text).unwrap();
        jobs.submit_with_id(id.clone(), JobSpec::Import(ImportSpec::default()), "admin").await.unwrap();
        finish(jobs, &id).await
    };
    let jobs = jobs_on(store.clone(), &dir.path().join("a")).await;
    jobs.set_events(Arc::new(Shelf::default()));
    let s = run(&jobs).await.summary.unwrap();
    assert_eq!((&s["events"], &s["points"], &s["rejected"]), (&json!(1), &json!(1), &json!(1)), "{s}");
    let e = s["errors"][0].as_str().unwrap();
    assert!(e.contains('2') && e.contains("severity"), "{e}");
    // Without the add-on: a clear failure.
    let jobs = jobs_on(store, &dir.path().join("b")).await;
    let job = run(&jobs).await;
    assert_eq!(job.status, Status::Failed);
    assert!(job.error.unwrap().contains("KairoX Events"));
    let spec = ExportSpec { events: vec!["a".into()], ..Default::default() };
    assert!(jobs.submit(JobSpec::Export(spec), "admin").await.is_err());
}
