//! Background job endpoints (served with the UI and admin endpoints).
//!
//! | Endpoint                                  | Needs | Notes                                      |
//! |-------------------------------------------|-------|--------------------------------------------|
//! | `GET    /api/v1/jobs`                     | read  | your jobs (an admin sees every job)        |
//! | `POST   /api/v1/jobs`                     | read  | `{type: "export", ...}`; `import` (from job storage) needs write; `config_backup` admin |
//! | `POST   /api/v1/jobs/import`              | write | body: the file; `?format=&dry_run=&file_name=`; `X-Passphrase` header for encrypted files |
//! | `POST   /api/v1/jobs/snapshots/upload`    | admin | body: a database snapshot file; `?file_name=&keep_days=`; checked, then listed |
//! | `GET    /api/v1/jobs/storage/test`        | admin | check the configured job storage           |
//! | `GET    /api/v1/jobs/{id}`                | read  | one job                                    |
//! | `POST   /api/v1/jobs/{id}/cancel`         | read  | stop a queued or running job               |
//! | `DELETE /api/v1/jobs/{id}`                | read  | cancel and delete with its files           |
//! | `GET    /api/v1/jobs/{id}/files/{name}`   | read  | download a finished job's file             |
//! | `GET    /api/v1/schedules`                | admin | repeating exports and backups              |
//! | `POST   /api/v1/schedules`                | admin | `{name, every_hours, first_run, job}`      |
//! | `PATCH  /api/v1/schedules/{id}`           | admin | `{enabled}`: pause or resume a schedule    |
//! | `DELETE /api/v1/schedules/{id}`           | admin | delete a schedule (its jobs stay)          |
//! | `POST   /api/v1/schedules/{id}/run`       | admin | start its job now                          |
//! | `POST   /api/v1/config/restore`           | admin | `{file, passphrase, confirm}`; preview unless `confirm` is `RESTORE` |
//!
//! The middleware asks for a signed-in user or an API key in every access
//! mode (the web UI needs a sign-in, so its endpoints do too); the
//! handlers check read, write and admin and add the rest: a job
//! belongs to whoever started it, and only an admin sees other people's.
//!
//! Passphrases (encrypted exports, encrypted imports, backups) travel in
//! the JSON body or the `X-Passphrase` header, never in the URL, and are
//! never stored or returned. Job files kept in object storage
//! (`[jobs] storage`) are streamed from there on download. In a cluster
//! without job storage, a file on another node's disk is streamed from
//! that node over the cluster gRPC API (`ReadJobFile`, see
//! [`connect_cluster`]); the rights checks above run here, on the node the
//! browser talks to, before anything is fetched.

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{Path, Query, Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::Engine;
use futures::StreamExt;
use kairox_auth::{Need, Permission, Principal, Security};
use kairox_jobs::import::{ImportFormat, ImportSpec, UPLOAD};
use kairox_jobs::schedule::NewSchedule;
use kairox_jobs::{FileBody, Job, JobSpec, Jobs, SubmitError};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use tokio::io::AsyncWriteExt;

/// Largest import upload. GUESS: 16 GiB; the file is streamed to disk.
const UPLOAD_LIMIT: usize = 16 << 30;

/// Header carrying the passphrase of an encrypted import upload.
const PASSPHRASE: &str = "x-passphrase";

/// Reads job files from other nodes over the cluster gRPC API.
struct ClusterFiles(std::sync::Weak<kairox_cluster::Cluster>);

#[kairox_cluster::async_trait]
impl kairox_jobs::PeerFiles for ClusterFiles {
    async fn read(
        &self,
        node: &str,
        id: &str,
        name: &str,
    ) -> Result<(u64, futures::stream::BoxStream<'static, std::io::Result<Bytes>>), String> {
        let c = self.0.upgrade().ok_or_else(|| "this server is shutting down".to_string())?;
        c.read_job_file(node, id, name).await
    }
}

/// In a cluster: serve this node's job files to other nodes, and fetch
/// files held by other nodes for downloads and restores here.
pub fn connect_cluster(cluster: &Arc<kairox_cluster::Cluster>, jobs: &Jobs) {
    let j = jobs.clone();
    cluster.set_job_files(move |id, name| j.file(id, name));
    jobs.set_peer_files(Arc::new(ClusterFiles(Arc::downgrade(cluster))));
}

#[derive(Clone)]
pub struct JobsState {
    pub jobs: Jobs,
    pub security: Arc<Security>,
}

pub fn routes(st: JobsState) -> Router {
    Router::new()
        .route("/api/v1/jobs", get(list).post(submit))
        .route("/api/v1/jobs/import", post(import).layer(axum::extract::DefaultBodyLimit::max(UPLOAD_LIMIT)))
        .route("/api/v1/jobs/snapshots/upload", post(upload_snapshot).layer(axum::extract::DefaultBodyLimit::disable()))
        .route("/api/v1/jobs/storage/test", get(test_storage))
        .route("/api/v1/jobs/{id}", get(one).delete(remove))
        .route("/api/v1/jobs/{id}/cancel", post(cancel))
        .route("/api/v1/jobs/{id}/files/{name}", get(download))
        .route("/api/v1/schedules", get(schedules).post(create_schedule))
        .route("/api/v1/schedules/{id}", axum::routing::delete(delete_schedule).patch(update_schedule))
        .route("/api/v1/schedules/{id}/run", post(run_schedule))
        .route("/api/v1/config/restore", post(restore))
        .with_state(st)
}

fn err(code: StatusCode, m: impl ToString) -> Response {
    (code, Json(json!({ "errors": [m.to_string()] }))).into_response()
}

fn submit_error(e: SubmitError) -> Response {
    match e {
        SubmitError::Invalid(m) => err(StatusCode::BAD_REQUEST, m),
        SubmitError::Storage(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

fn principal(req: &Request) -> Principal {
    req.extensions().get::<Principal>().cloned().unwrap_or(Principal::Anonymous)
}

/// The owner label stored on a job.
pub fn owner(p: &Principal) -> String {
    p.label()
}

fn allowed(st: &JobsState, p: &Principal, need: Need) -> Result<(), Response> {
    st.security.authorize(p, need).map_err(|e| match e {
        kairox_auth::AuthError::Unauthenticated(m) => err(StatusCode::UNAUTHORIZED, m),
        kairox_auth::AuthError::Forbidden(m) => err(StatusCode::FORBIDDEN, m),
    })
}

/// The metrics in an import file are known only once it is read, so a caller
/// limited to some metrics may only try a file (dry run).
fn import_allowed(st: &JobsState, p: &Principal) -> Result<(), Response> {
    if st.security.unrestricted(p, Permission::Write) {
        return Ok(());
    }
    Err(err(
        StatusCode::FORBIDDEN,
        "importing writes any metric in the file: it needs an administrator or a key or user allowed to write every metric (a dry run is fine)",
    ))
}

/// An export by a caller limited to some metrics may name only metrics it
/// may read, and no patterns (they could match more later).
fn export_allowed(st: &JobsState, p: &Principal, e: &kairox_jobs::export::ExportSpec) -> Result<(), Response> {
    if st.security.unrestricted(p, Permission::Read) {
        return Ok(());
    }
    if let Some(m) = e.metrics.iter().chain(&e.events).find(|m| m.contains('*')) {
        return Err(err(
            StatusCode::FORBIDDEN,
            format!("'{m}': your access covers only some metrics, so list names instead of patterns"),
        ));
    }
    // Streams of events have rules under names of their own.
    let streams = e.events.iter().map(|s| format!("{}{}", crate::events::RULE_PREFIX, s.trim()));
    let names: Vec<String> = e.metrics.iter().map(|m| m.trim().to_string()).chain(streams).collect();
    st.security.check_metrics(p, names.iter().map(String::as_str), Permission::Read).map_err(|e| match e {
        kairox_auth::AuthError::Unauthenticated(m) => err(StatusCode::UNAUTHORIZED, m),
        kairox_auth::AuthError::Forbidden(m) => err(StatusCode::FORBIDDEN, m),
    })
}

/// Rules with tag conditions: an export must stay inside the series the
/// caller may read. With one condition set for every metric the export's
/// tag filter is narrowed to it; otherwise the export must already ask for
/// series inside one of them.
fn export_tags(st: &JobsState, p: &Principal, spec: &mut kairox_jobs::export::ExportSpec) -> Result<(), Response> {
    use kairox_auth::SeriesScope;
    if !st.security.has_tag_conditions(p) {
        return Ok(());
    }
    let asked = kairox_storage::TagFilter { tags: spec.tags.clone() };
    let mut narrowed: Option<kairox_storage::TagFilter> = None;
    for m in &spec.metrics {
        let m = m.trim();
        let fs = match st.security.series_scope(p, m, Permission::Read) {
            SeriesScope::All => continue,
            SeriesScope::Nothing => {
                return Err(err(StatusCode::FORBIDDEN, format!("no permission to read metric '{m}'")));
            }
            SeriesScope::Only(fs) => fs,
        };
        if fs.iter().any(|f| asked.within(f)) {
            continue;
        }
        let one = match fs.as_slice() {
            [f] => asked.intersect(f),
            _ => None,
        };
        match (one, &narrowed) {
            (Some(n), None) => narrowed = Some(n),
            (Some(n), Some(prev)) if *prev == n => {}
            _ => {
                let allowed: Vec<String> = fs.iter().map(|f| kairox_auth::acl::tags_text(&f.tags)).collect();
                return Err(err(
                    StatusCode::FORBIDDEN,
                    format!(
                        "'{m}': you may read only series with {}; set the export's tags to one of these",
                        allowed.join(" or ")
                    ),
                ));
            }
        }
    }
    if let Some(n) = narrowed {
        // Every metric the export reads must allow the narrowed filter.
        for m in &spec.metrics {
            let inside = match st.security.series_scope(p, m.trim(), Permission::Read) {
                SeriesScope::All => true,
                SeriesScope::Nothing => false,
                SeriesScope::Only(fs) => fs.iter().any(|f| n.within(f)),
            };
            if !inside {
                return Err(err(
                    StatusCode::FORBIDDEN,
                    format!("'{}': your rules differ by metric; export these metrics separately", m.trim()),
                ));
            }
        }
        spec.tags = n.tags;
    }
    Ok(())
}

/// The job, if `p` may see it (404 otherwise, so ids do not leak).
fn visible(st: &JobsState, p: &Principal, id: &str) -> Result<Job, Response> {
    st.jobs
        .get(id)
        .filter(|j| p.is_admin() || j.owner == owner(p))
        .ok_or_else(|| err(StatusCode::NOT_FOUND, format!("no such job: {id}")))
}

async fn list(State(st): State<JobsState>, req: Request) -> Response {
    let p = principal(&req);
    let me = owner(&p);
    let jobs: Vec<Job> = st.jobs.list().into_iter().filter(|j| p.is_admin() || j.owner == me).collect();
    Json(json!({ "jobs": jobs })).into_response()
}

async fn submit(State(st): State<JobsState>, req: Request) -> Response {
    let p = principal(&req);
    let body = match axum::body::to_bytes(req.into_body(), 1 << 20).await {
        Ok(b) => b,
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    };
    let spec: JobSpec = match serde_json::from_slice(&body) {
        Ok(s) => s,
        Err(e) => return err(StatusCode::BAD_REQUEST, format!("Invalid job: {e}")),
    };
    let need = match &spec {
        JobSpec::Export(_) => Need::Read,
        JobSpec::Import(i) if i.source.is_some() => Need::Write,
        JobSpec::Import(_) => {
            return err(StatusCode::BAD_REQUEST, "upload imports to /api/v1/jobs/import, or name a source file");
        }
        // Reads a whole other keyspace and writes any metric.
        JobSpec::ImportKairosdb(_) | JobSpec::ConfigBackup(_) => Need::Admin,
        // Deletes stored points; rewrites storage.
        JobSpec::Compress(_) | JobSpec::PackBlocks(_) => Need::Admin,
        // Every stored point, in or out.
        JobSpec::DbSnapshot(_) | JobSpec::DbRestore(_) => Need::Admin,
    };
    if let Err(r) = allowed(&st, &p, need) {
        return r;
    }
    if let JobSpec::Import(i) = &spec
        && !i.dry_run
        && let Err(r) = import_allowed(&st, &p)
    {
        return r;
    }
    let mut spec = spec;
    if let JobSpec::Export(e) = &mut spec
        && let Err(r) = export_allowed(&st, &p, e).and_then(|()| export_tags(&st, &p, e))
    {
        return r;
    }
    match st.jobs.submit(spec, &owner(&p)).await {
        Ok(j) => {
            let detail = format!("{} job", j.spec.kind());
            let id = j.id.clone();
            crate::auth::noted((StatusCode::ACCEPTED, Json(j)).into_response(), Some(id), detail)
        }
        Err(e) => submit_error(e),
    }
}

// Schedules run unattended, so only the admin manages them.

async fn schedules(State(st): State<JobsState>, req: Request) -> Response {
    if let Err(r) = allowed(&st, &principal(&req), Need::Admin) {
        return r;
    }
    Json(json!({ "schedules": st.jobs.schedules() })).into_response()
}

async fn create_schedule(State(st): State<JobsState>, req: Request) -> Response {
    let p = principal(&req);
    if let Err(r) = allowed(&st, &p, Need::Admin) {
        return r;
    }
    let body = match axum::body::to_bytes(req.into_body(), 1 << 20).await {
        Ok(b) => b,
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    };
    let s: NewSchedule = match serde_json::from_slice(&body) {
        Ok(s) => s,
        Err(e) => return err(StatusCode::BAD_REQUEST, format!("Invalid schedule: {e}")),
    };
    match st.jobs.create_schedule(s, &owner(&p)).await {
        Ok(s) => (StatusCode::CREATED, Json(s)).into_response(),
        Err(e) => submit_error(e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScheduleUpdate {
    enabled: bool,
}

async fn update_schedule(State(st): State<JobsState>, Path(id): Path<String>, req: Request) -> Response {
    if let Err(r) = allowed(&st, &principal(&req), Need::Admin) {
        return r;
    }
    let body = match axum::body::to_bytes(req.into_body(), 1 << 16).await {
        Ok(b) => b,
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    };
    let u: ScheduleUpdate = match serde_json::from_slice(&body) {
        Ok(u) => u,
        Err(e) => return err(StatusCode::BAD_REQUEST, format!("Invalid change: {e}")),
    };
    match st.jobs.set_schedule_enabled(&id, u.enabled).await {
        Ok(Some(s)) => Json(s).into_response(),
        Ok(None) => err(StatusCode::NOT_FOUND, format!("no such schedule: {id}")),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn delete_schedule(State(st): State<JobsState>, Path(id): Path<String>, req: Request) -> Response {
    if let Err(r) = allowed(&st, &principal(&req), Need::Admin) {
        return r;
    }
    match st.jobs.delete_schedule(&id).await {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => err(StatusCode::NOT_FOUND, format!("no such schedule: {id}")),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn run_schedule(State(st): State<JobsState>, Path(id): Path<String>, req: Request) -> Response {
    if let Err(r) = allowed(&st, &principal(&req), Need::Admin) {
        return r;
    }
    if st.jobs.schedule(&id).is_none() {
        return err(StatusCode::NOT_FOUND, format!("no such schedule: {id}"));
    }
    match st.jobs.run_schedule(&id).await {
        Ok(j) => (StatusCode::ACCEPTED, Json(j)).into_response(),
        Err(e) => submit_error(e),
    }
}

#[derive(Deserialize)]
struct ImportParams {
    #[serde(default)]
    format: ImportFormat,
    #[serde(default)]
    dry_run: bool,
    file_name: Option<String>,
}

async fn import(State(st): State<JobsState>, Query(q): Query<ImportParams>, req: Request) -> Response {
    let p = principal(&req);
    if let Err(r) = allowed(&st, &p, if q.dry_run { Need::Read } else { Need::Write }) {
        return r;
    }
    if !q.dry_run
        && let Err(r) = import_allowed(&st, &p)
    {
        return r;
    }
    let passphrase = req.headers().get(PASSPHRASE).and_then(|v| v.to_str().ok()).map(str::to_string);
    let (id, dir) = match st.jobs.new_id() {
        Ok(x) => x,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let path = dir.join(UPLOAD);
    let saved = async {
        let mut f = tokio::fs::File::create(&path).await?;
        let mut stream = req.into_body().into_data_stream();
        let mut n = 0u64;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(std::io::Error::other)?;
            n += chunk.len() as u64;
            f.write_all(&chunk).await?;
        }
        f.sync_all().await?;
        Ok::<u64, std::io::Error>(n)
    }
    .await;
    match saved {
        Ok(0) => {
            let _ = std::fs::remove_dir_all(&dir);
            return err(StatusCode::BAD_REQUEST, "the uploaded file is empty");
        }
        Ok(_) => {}
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            return err(StatusCode::BAD_REQUEST, format!("upload failed: {e}"));
        }
    }
    let spec = ImportSpec {
        format: q.format,
        dry_run: q.dry_run,
        file_name: q.file_name,
        passphrase: passphrase.unwrap_or_default(),
        ..Default::default()
    };
    match st.jobs.submit_with_id(id, JobSpec::Import(spec), &owner(&p)).await {
        Ok(j) => (StatusCode::ACCEPTED, Json(j)).into_response(),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            submit_error(e)
        }
    }
}

#[derive(Deserialize)]
struct SnapshotUploadParams {
    file_name: Option<String>,
    keep_days: Option<u32>,
}

/// A database snapshot file from another installation (or saved
/// elsewhere): streamed to the job folder, its header checked at once,
/// then a `db_snapshot` job reads it completely and lists it for restore.
async fn upload_snapshot(State(st): State<JobsState>, Query(q): Query<SnapshotUploadParams>, req: Request) -> Response {
    let p = principal(&req);
    if let Err(r) = allowed(&st, &p, Need::Admin) {
        return r;
    }
    let max = st.jobs.config().snapshot_upload_max;
    let too_big = || {
        err(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!(
                "the file is larger than {} GB, the most allowed (Settings > Background jobs > Largest snapshot upload)",
                max >> 30
            ),
        )
    };
    let declared =
        req.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > max) {
        return too_big();
    }
    let (id, dir) = match st.jobs.new_id() {
        Ok(x) => x,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let path = dir.join(kairox_jobs::snapshot::UPLOAD);
    let saved = async {
        let mut f = tokio::fs::File::create(&path).await?;
        let mut stream = req.into_body().into_data_stream();
        let mut n = 0u64;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(std::io::Error::other)?;
            n += chunk.len() as u64;
            if n > max {
                return Ok(None);
            }
            f.write_all(&chunk).await?;
        }
        f.sync_all().await?;
        Ok::<Option<u64>, std::io::Error>(Some(n))
    }
    .await;
    let fail = |r: Response| {
        let _ = std::fs::remove_dir_all(&dir);
        r
    };
    match saved {
        Ok(None) => return fail(too_big()),
        Ok(Some(0)) => return fail(err(StatusCode::BAD_REQUEST, "the uploaded file is empty")),
        Ok(Some(_)) => {}
        Err(e) => return fail(err(StatusCode::BAD_REQUEST, format!("upload failed: {e}"))),
    }
    let p2 = path.clone();
    match tokio::task::spawn_blocking(move || kairox_jobs::snapshot::check_header(&p2)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return fail(err(StatusCode::BAD_REQUEST, e)),
        Err(e) => return fail(err(StatusCode::INTERNAL_SERVER_ERROR, e)),
    }
    let name = q
        .file_name
        .map(|n| n.chars().filter(|c| !c.is_control()).take(200).collect::<String>())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "uploaded snapshot".into());
    let spec = kairox_jobs::snapshot::SnapshotSpec { keep_days: q.keep_days.unwrap_or(30), uploaded: Some(name) };
    match st.jobs.submit_with_id(id.clone(), JobSpec::DbSnapshot(spec), &owner(&p)).await {
        Ok(j) => crate::auth::noted((StatusCode::ACCEPTED, Json(j)).into_response(), Some(id), "snapshot upload"),
        Err(e) => fail(submit_error(e)),
    }
}

async fn one(State(st): State<JobsState>, Path(id): Path<String>, req: Request) -> Response {
    match visible(&st, &principal(&req), &id) {
        Ok(j) => Json(j).into_response(),
        Err(r) => r,
    }
}

async fn cancel(State(st): State<JobsState>, Path(id): Path<String>, req: Request) -> Response {
    if let Err(r) = visible(&st, &principal(&req), &id) {
        return r;
    }
    if st.jobs.cancel(&id) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        err(StatusCode::CONFLICT, "the job has already finished")
    }
}

async fn remove(State(st): State<JobsState>, Path(id): Path<String>, req: Request) -> Response {
    if let Err(r) = visible(&st, &principal(&req), &id) {
        return r;
    }
    match st.jobs.delete(&id).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn download(State(st): State<JobsState>, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
    if let Err(r) = visible(&st, &principal(&req), &id) {
        return r;
    }
    let mut res = match st.jobs.open_file(&id, &name).await {
        Ok(Some(FileBody::Local(path))) => {
            let (parts, _) = req.into_parts();
            let req = Request::from_parts(parts, Body::empty());
            let Ok(r) = tower::ServiceExt::oneshot(tower_http::services::ServeFile::new(path), req).await;
            r.into_response()
        }
        Ok(Some(FileBody::Remote { size, stream })) => {
            let mut res = Body::from_stream(stream).into_response();
            res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
            res.headers_mut().insert(header::CONTENT_LENGTH, HeaderValue::from(size));
            res
        }
        Ok(None) => {
            return match st.jobs.get(&id).and_then(|j| st.jobs.held_elsewhere(&j)) {
                Some(node) => err(
                    StatusCode::NOT_FOUND,
                    format!(
                        "the file is on server {node}, which ran the job: download it from that server's web UI, or keep job files in shared storage (Settings > Background jobs > Storage location)"
                    ),
                ),
                None => err(StatusCode::NOT_FOUND, format!("no such file: {name}")),
            };
        }
        // The server holding the file is down or lost it.
        Err(kairox_core::Error::Unavailable(m)) => return err(StatusCode::SERVICE_UNAVAILABLE, m),
        Err(e) => return err(StatusCode::BAD_GATEWAY, e),
    };
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
        res.headers_mut().insert(header::CONTENT_DISPOSITION, v);
    }
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// Check the configured job storage: write, read back and delete a test file.
async fn test_storage(State(st): State<JobsState>, req: Request) -> Response {
    if let Err(r) = allowed(&st, &principal(&req), Need::Admin) {
        return r;
    }
    match st.jobs.test_storage().await {
        Some(t) => Json(t).into_response(),
        None => Json(json!({
            "ok": true,
            "location": st.jobs.config().dir.display().to_string(),
            "provider": null,
            "message": "job files are kept on this node's disk ([jobs] storage is not set)",
            "millis": 0,
        }))
        .into_response(),
    }
}

#[derive(Deserialize)]
struct RestoreRequest {
    /// The backup file, base64.
    file: String,
    passphrase: String,
    /// `RESTORE` applies; anything else only previews.
    confirm: Option<String>,
}

async fn restore(State(st): State<JobsState>, req: Request) -> Response {
    let p = principal(&req);
    if let Err(r) = allowed(&st, &p, Need::Admin) {
        return r;
    }
    let body: Bytes = match axum::body::to_bytes(req.into_body(), 16 << 20).await {
        Ok(b) => b,
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    };
    let r: RestoreRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => return err(StatusCode::BAD_REQUEST, format!("Invalid json: {e}")),
    };
    let Ok(file) = base64::engine::general_purpose::STANDARD.decode(r.file.trim()) else {
        return err(StatusCode::BAD_REQUEST, "file must be base64");
    };
    let apply = r.confirm.as_deref() == Some("RESTORE");
    match kairox_jobs::backup::restore(st.jobs.security_records().as_ref(), &file, &r.passphrase, apply).await {
        Ok(report) => {
            if apply {
                tracing::warn!("security records restored from a backup");
                if let Err(e) = st.security.reload().await {
                    return err(StatusCode::INTERNAL_SERVER_ERROR, e);
                }
            }
            Json(report).into_response()
        }
        Err(e) => submit_error(e),
    }
}
