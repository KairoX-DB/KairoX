//! KairosDB's roll-up API (`/api/v1/rollups`) and the timer that runs the
//! tasks. Tasks and their status live in the metadata store (service
//! `_rollups`), so every node sees the same tasks; one node runs them
//! (`[jobs] run_rollups`). The roll-up itself is `kairox_query::rollup`.

use crate::{AccessExt, AppState, Ctx, errors, now_ms, storage_error};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use kairox_query::rollup;
use kairox_storage::ServiceKeyStore;
use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

const SERVICE: &str = "_rollups";
const TASK: &str = "task";
const STATUS: &str = "status";

fn not_found(id: &str) -> Response {
    errors(StatusCode::NOT_FOUND, vec![format!("Resource not found for id {id}")])
}

fn created(id: &str, name: &str) -> Response {
    Json(json!({"id": id, "name": name, "attributes": {"url": format!("/api/v1/rollups/{id}")}})).into_response()
}

fn new_id() -> String {
    let h = kairox_jobs::random_hex(16);
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

fn rfc3339(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms).map(|t| t.to_string()).unwrap_or_default()
}

async fn load(store: &dyn ServiceKeyStore, id: &str) -> kairox_core::Result<Option<J>> {
    Ok(store.meta_get(SERVICE, TASK, id).await?.and_then(|s| serde_json::from_str(&s).ok()))
}

/// Every task, oldest id order.
pub async fn tasks(store: &dyn ServiceKeyStore) -> kairox_core::Result<Vec<(String, J)>> {
    let mut out = Vec::new();
    for id in store.meta_keys(SERVICE, TASK).await? {
        if let Some(t) = load(store, &id).await? {
            out.push((id, t));
        }
    }
    Ok(out)
}

/// Run one task now and record its status.
pub async fn run_task(store: &AppState, id: &str, body: &J, next: Option<i64>) -> kairox_core::Result<J> {
    let old: Option<J> = store.meta_get(SERVICE, STATUS, id).await?.and_then(|s| serde_json::from_str(&s).ok());
    let since = old.as_ref().and_then(|s| s["window_end"].as_i64());
    let now = now_ms();
    let t0 = std::time::Instant::now();
    let outcomes = rollup::run(store.as_ref(), body, since, now).await;
    let took = t0.elapsed().as_millis() as i64;
    let statuses: Vec<J> = outcomes
        .iter()
        .map(|o| {
            let mut s = json!({
                "metric_name": o.metric,
                "save_as": o.save_as,
                "last_executed": rfc3339(now),
                "last_execution_time": now,
                "data_point_count": o.points,
                "execution_length": took,
            });
            if let Some(e) = &o.error {
                s["error_message"] = json!(e);
            }
            s
        })
        .collect();
    let failed = outcomes.iter().any(|o| o.error.is_some());
    for o in outcomes.iter().filter(|o| o.error.is_some()) {
        tracing::warn!(task = id, save_as = %o.save_as, error = o.error.as_deref().unwrap_or(""), "roll-up failed");
    }
    let mut status = json!({"statuses": statuses});
    // A failed run is retried from the same place.
    status["window_end"] = json!(if failed { since } else { Some(now) });
    if let Some(n) = next {
        status["next_scheduled"] = json!(rfc3339(n));
    }
    store.meta_put(SERVICE, STATUS, id, &status.to_string()).await?;
    Ok(status)
}

/// Run due tasks every 10 seconds: each on the boundaries of its interval.
/// With `leader`, tasks run only while it returns true (in a cluster, on
/// the node holding the coordinator lease).
pub fn spawn_scheduler(
    store: AppState,
    leader: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut next: HashMap<String, (i64, String)> = HashMap::new();
        let mut tick = tokio::time::interval(Duration::from_secs(10));
        loop {
            tick.tick().await;
            if leader.as_ref().is_some_and(|is_leader| !is_leader()) {
                // Another node runs them; start fresh when this one takes over.
                next.clear();
                continue;
            }
            let list = match tasks(store.as_ref()).await {
                Ok(l) => l,
                Err(e) => {
                    tracing::warn!("roll-ups: list tasks: {e}");
                    continue;
                }
            };
            let now = now_ms();
            next.retain(|id, _| list.iter().any(|(i, _)| i == id));
            for (id, body) in list {
                let Ok(task) = rollup::validate(&body, now) else { continue };
                let text = body.to_string();
                // A changed task starts a fresh schedule.
                let due = match next.get(&id) {
                    Some((due, t)) if *t == text => *due,
                    _ => {
                        let due = rollup::next_run(task.interval_ms, now);
                        next.insert(id.clone(), (due, text.clone()));
                        due
                    }
                };
                if now >= due {
                    let n = rollup::next_run(task.interval_ms, now);
                    next.insert(id.clone(), (n, text));
                    if let Err(e) = run_task(&store, &id, &body, Some(n)).await {
                        tracing::warn!(task = %id, "roll-up status: {e}");
                    }
                }
            }
        }
    })
}

/// Every metric a task reads or writes.
fn metrics_of(task: &J) -> Vec<String> {
    let mut out = Vec::new();
    for r in task["rollups"].as_array().into_iter().flatten() {
        out.extend(r["save_as"].as_str().map(str::to_string));
        for m in r["query"]["metrics"].as_array().into_iter().flatten() {
            out.extend(m["name"].as_str().map(str::to_string));
        }
    }
    out
}

/// A task names metrics, so a caller sees it only when it may read them all.
fn visible(access: &AccessExt, task: &J) -> bool {
    access.as_ref().is_none_or(|a| a.sees(metrics_of(task)))
}

pub async fn list(State(api): State<Ctx>, access: AccessExt) -> Response {
    match tasks(api.store.as_ref()).await {
        Ok(l) => Json(
            l.iter().filter(|(_, b)| visible(&access, b)).map(|(id, b)| rollup::with_id(b, id)).collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => storage_error(e),
    }
}

async fn save(api: &Ctx, id: &str, body: J) -> Response {
    let task = match rollup::validate(&body, now_ms()) {
        Ok(t) => t,
        Err(e) => return errors(StatusCode::BAD_REQUEST, e),
    };
    let stored = rollup::with_id(&body, id);
    if let Err(e) = api.store.meta_put(SERVICE, TASK, id, &stored.to_string()).await {
        return storage_error(e);
    }
    // A changed task starts again from its query's start.
    if let Err(e) = api.store.meta_delete(SERVICE, STATUS, id).await {
        return storage_error(e);
    }
    created(id, &task.name)
}

pub async fn create(State(api): State<Ctx>, Json(body): Json<J>) -> Response {
    save(&api, &new_id(), body).await
}

pub async fn get_one(State(api): State<Ctx>, access: AccessExt, Path(id): Path<String>) -> Response {
    match load(api.store.as_ref(), &id).await {
        Ok(Some(t)) if visible(&access, &t) => Json(t).into_response(),
        Ok(_) => not_found(&id),
        Err(e) => storage_error(e),
    }
}

pub async fn update(State(api): State<Ctx>, Path(id): Path<String>, Json(body): Json<J>) -> Response {
    match load(api.store.as_ref(), &id).await {
        Ok(Some(_)) => save(&api, &id, body).await,
        Ok(None) => not_found(&id),
        Err(e) => storage_error(e),
    }
}

pub async fn remove(State(api): State<Ctx>, Path(id): Path<String>) -> Response {
    match load(api.store.as_ref(), &id).await {
        Ok(Some(_)) => {}
        Ok(None) => return not_found(&id),
        Err(e) => return storage_error(e),
    }
    for key in [TASK, STATUS] {
        if let Err(e) = api.store.meta_delete(SERVICE, key, &id).await {
            return storage_error(e);
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

pub async fn status(State(api): State<Ctx>, access: AccessExt, Path(id): Path<String>) -> Response {
    match load(api.store.as_ref(), &id).await {
        Ok(Some(t)) if !visible(&access, &t) => return not_found(&id),
        Ok(_) => {}
        Err(e) => return storage_error(e),
    }
    match api.store.meta_get(SERVICE, STATUS, &id).await {
        Ok(Some(s)) => {
            let mut s: J = serde_json::from_str(&s).unwrap_or(J::Null);
            if let Some(o) = s.as_object_mut() {
                o.remove("window_end");
            }
            Json(s).into_response()
        }
        Ok(None) => errors(StatusCode::NOT_FOUND, vec![format!("Status not found for id {id}")]),
        Err(e) => storage_error(e),
    }
}

/// KairoX extension: run a task now.
pub async fn run_now(State(api): State<Ctx>, Path(id): Path<String>) -> Response {
    let body = match load(api.store.as_ref(), &id).await {
        Ok(Some(t)) => t,
        Ok(None) => return not_found(&id),
        Err(e) => return storage_error(e),
    };
    match run_task(&crate::live::store(&api), &id, &body, None).await {
        Ok(mut s) => {
            if let Some(o) = s.as_object_mut() {
                o.remove("window_end");
            }
            Json(s).into_response()
        }
        Err(e) => storage_error(e),
    }
}
