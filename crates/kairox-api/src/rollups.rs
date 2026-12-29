//! KairosDB's roll-up API (`/api/v1/rollups`) and the timer that runs the
//! tasks. Tasks and their status live in the metadata store (service
//! `_rollups`), so every node sees the same tasks; one node runs them
//! (`[jobs] run_rollups`). The roll-up itself is `kairox_query::rollup`.
//!
//! For tasks with `recalculate_late`, every node tells its storage which
//! metrics to watch ([`spawn_watcher`]); the node that runs the tasks reads
//! the notes the storages leave ([`kairox_storage::late`]) and calculates
//! those periods again once they are quiet ([`recalculate`]).

use crate::{AccessExt, AppState, Ctx, errors, now_ms, storage_error};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use kairox_query::rollup;
use kairox_storage::late::{self, Note, QUIET_MS, Watch, Watches};
use kairox_storage::{ServiceKeyStore, Storage};
use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

const SERVICE: &str = "_rollups";
const TASK: &str = "task";
const STATUS: &str = "status";

/// Late values still arriving: calculate anyway after this long.
const MAX_WAIT_MS: i64 = 10 * 60_000;
/// How often a node reads which metrics to watch.
const WATCH_EVERY: Duration = Duration::from_secs(10);
/// By then every node watches for a task just saved: a calculation from the
/// task's start must begin later to be complete.
const WATCHED_AFTER_MS: i64 = 30_000;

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

async fn load_status(store: &dyn ServiceKeyStore, id: &str) -> kairox_core::Result<J> {
    let s = store.meta_get(SERVICE, STATUS, id).await?;
    Ok(s.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_else(|| json!({})))
}

/// One run or recalculation of a task at a time on this node, so that none
/// stores what it read before the other did.
async fn turn(id: &str) -> tokio::sync::OwnedMutexGuard<()> {
    type Turns = std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>;
    static TURNS: std::sync::OnceLock<Turns> = std::sync::OnceLock::new();
    let turn = {
        let mut all = TURNS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
        all.entry(id.to_string()).or_default().clone()
    };
    turn.lock_owned().await
}

/// Run one task now and record its status.
pub async fn run_task(store: &AppState, id: &str, body: &J, next: Option<i64>) -> kairox_core::Result<J> {
    let _turn = turn(id).await;
    let old = load_status(store.as_ref(), id).await?;
    let since = old["window_end"].as_i64();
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
    // Too soon after saving, another node may not watch for late values yet:
    // the next run starts from the beginning once more.
    let saved = old["saved"].as_i64().unwrap_or(0);
    let too_soon = since.is_none() && rollup::recalculates(body) && now - saved < WATCHED_AFTER_MS;
    let mut status = json!({"statuses": statuses, "saved": saved});
    // A failed run is retried from the same place.
    status["window_end"] = json!(if failed || too_soon { since } else { Some(now) });
    if let Some(r) = old.get("recalculated") {
        status["recalculated"] = r.clone();
    }
    if let Some(n) = next {
        status["next_scheduled"] = json!(rfc3339(n));
    }
    // Changed while it ran: the new task starts from its own beginning.
    if load_status(store.as_ref(), id).await?["saved"].as_i64().unwrap_or(0) != saved {
        return Ok(status);
    }
    store.meta_put(SERVICE, STATUS, id, &status.to_string()).await?;
    Ok(status)
}

/// The notes that are ready, joined where their periods overlap: quiet for
/// [`QUIET_MS`], waiting for [`MAX_WAIT_MS`], or all of them with `at_once`.
fn ready(mut notes: Vec<Note>, now: i64, at_once: bool) -> Vec<Vec<Note>> {
    notes.sort_unstable_by_key(|n| (n.part, n.start, n.end));
    let mut groups: Vec<(i64, Vec<Note>)> = Vec::new();
    for n in notes {
        match groups.last_mut() {
            Some((end, g)) if g[0].part == n.part && n.start < *end => {
                *end = n.end.max(*end);
                g.push(n);
            }
            _ => groups.push((n.end, vec![n])),
        }
    }
    groups
        .into_iter()
        .map(|g| g.1)
        .filter(|g| {
            let newest = g.iter().map(|n| n.written).max().unwrap_or(now);
            let oldest = g.iter().map(|n| n.written).min().unwrap_or(now);
            at_once || now - newest >= QUIET_MS || now - oldest >= MAX_WAIT_MS
        })
        .collect()
}

/// Calculate the periods with late values again. Returns how many notes it
/// dealt with. With `at_once` it does not wait for them to be quiet.
pub async fn recalculate(store: &AppState, id: &str, body: &J, at_once: bool) -> kairox_core::Result<usize> {
    if ready(late::notes(store.as_ref(), id).await?, now_ms(), at_once).is_empty() {
        return Ok(0);
    }
    let _turn = turn(id).await;
    // Read again: what was waiting may have been done meanwhile. The notes
    // come before the readings, so a reading not seen below has a newer note.
    let now = now_ms();
    let groups = ready(late::notes(store.as_ref(), id).await?, now, at_once);
    let mut by_part: std::collections::BTreeMap<usize, Vec<Note>> = Default::default();
    for n in groups.into_iter().flatten() {
        by_part.entry(n.part).or_default().push(n);
    }
    let mut done = 0;
    for (part, notes) in by_part {
        let ranges: Vec<(i64, i64)> = notes.iter().map(|n| (n.start, n.end)).collect();
        let t0 = std::time::Instant::now();
        let outcome = rollup::recalculate(store.as_ref(), body, part, &ranges, now).await;
        if let Some(e) = outcome.as_ref().and_then(|o| o.error.as_ref()) {
            tracing::warn!(task = id, error = %e, "roll-up: recalculating after late values failed; it is tried again");
            continue;
        }
        // Younger notes stay: a reading that came later may rely on them.
        let old: Vec<Note> = notes.into_iter().filter(|n| now - n.written >= QUIET_MS).collect();
        late::remove(store.as_ref(), id, &old).await?;
        done += ranges.len();
        if let Some(o) = outcome {
            tracing::info!(task = id, save_as = %o.save_as, values = o.points, ms = t0.elapsed().as_millis() as u64,
                "roll-up recalculated after late values");
            let mut status = load_status(store.as_ref(), id).await?;
            status["recalculated"] = json!({"at": now, "values": o.points});
            store.meta_put(SERVICE, STATUS, id, &status.to_string()).await?;
        }
    }
    Ok(done)
}

/// Remove notes nobody reads any more: of tasks deleted, or with
/// `recalculate_late` turned off.
async fn clean_notes(store: &AppState, tasks: &[(String, J)]) -> kairox_core::Result<()> {
    for reader in store.meta_service_keys(late::SERVICE).await? {
        if tasks.iter().any(|(id, b)| *id == reader && rollup::recalculates(b)) {
            continue;
        }
        // A task turned on after `tasks` was read has only young notes.
        let old: Vec<Note> = late::notes(store.as_ref(), &reader)
            .await?
            .into_iter()
            .filter(|n| now_ms() - n.written > 300_000)
            .collect();
        late::remove(store.as_ref(), &reader, &old).await?;
    }
    Ok(())
}

/// Tell the storage which metrics to note late changes of.
pub async fn watch<S: Storage + ?Sized>(store: &S, watches: &Watches) -> kairox_core::Result<()> {
    let mut by_metric: HashMap<String, Vec<Watch>> = HashMap::new();
    let ids = store.meta_keys(SERVICE, TASK).await?;
    for id in ids {
        let Some(body) = store.meta_get(SERVICE, TASK, &id).await? else { continue };
        let Ok(body) = serde_json::from_str::<J>(&body) else { continue };
        for (metric, part, period) in rollup::watches(&body, now_ms()) {
            by_metric.entry(metric).or_default().push(Watch { reader: id.clone(), part, period });
        }
    }
    watches.set(by_metric);
    Ok(())
}

/// Keep this node's watch list current. Every node that writes needs it.
pub fn spawn_watcher<S: Storage + ?Sized + 'static>(store: Arc<S>, watches: Arc<Watches>) {
    tokio::spawn(async move {
        let mut started = false;
        loop {
            match watch(store.as_ref(), &watches).await {
                Ok(()) => started = true,
                // The list stays as it was. Until there is a first one, writes wait in the log.
                Err(e) => tracing::warn!("roll-ups: read which metrics to watch for late values: {e}"),
            }
            tokio::time::sleep(if started { WATCH_EVERY } else { Duration::from_secs(2) }).await;
        }
    });
}

/// When a task seen for the first time (or changed) runs next. One that
/// recalculates late values starts with everything from its start, as soon
/// as every node watches for it.
async fn first_due(store: &AppState, id: &str, body: &J, interval_ms: i64, now: i64) -> i64 {
    let due = rollup::next_run(interval_ms, now);
    if !rollup::recalculates(body) {
        return due;
    }
    match load_status(store.as_ref(), id).await {
        Ok(s) if s["window_end"].is_null() => due.min(s["saved"].as_i64().unwrap_or(now) + WATCHED_AFTER_MS),
        _ => due,
    }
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
            for (id, body) in &list {
                let Ok(task) = rollup::validate(body, now) else { continue };
                let text = body.to_string();
                // A changed task starts a fresh schedule.
                let due = match next.get(id) {
                    Some((due, t)) if *t == text => *due,
                    _ => {
                        let due = first_due(&store, id, body, task.interval_ms, now).await;
                        next.insert(id.clone(), (due, text.clone()));
                        due
                    }
                };
                if now >= due {
                    let n = rollup::next_run(task.interval_ms, now);
                    next.insert(id.clone(), (n, text));
                    if let Err(e) = run_task(&store, id, body, Some(n)).await {
                        tracing::warn!(task = %id, "roll-up status: {e}");
                    }
                }
                if rollup::recalculates(body)
                    && let Err(e) = recalculate(&store, id, body, false).await
                {
                    tracing::warn!(task = %id, "roll-up: late values: {e}");
                }
            }
            if let Err(e) = clean_notes(&store, &list).await {
                tracing::warn!("roll-ups: remove old notes: {e}");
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
    // Removing values whose readings are gone must not touch another task's.
    let others = match tasks(api.store.as_ref()).await {
        Ok(l) => l,
        Err(e) => return storage_error(e),
    };
    for (_, other) in others.iter().filter(|(i, _)| i != id) {
        if (rollup::recalculates(&body) || rollup::recalculates(other))
            && let Some((save_as, metric)) = rollup::shared_target(&body, other)
        {
            let name = other["name"].as_str().unwrap_or_default();
            return errors(
                StatusCode::BAD_REQUEST,
                vec![format!(
                    "the roll-up '{name}' also saves {metric} as {save_as}; with recalculate_late each needs a save_as of its own"
                )],
            );
        }
    }
    let stored = rollup::with_id(&body, id);
    // Only turning the recalculation off changes nothing that was calculated.
    let turned_off = others.iter().find(|(i, _)| i == id).is_some_and(|(_, old)| {
        let without = |b: &J| {
            let mut b = b.clone();
            b.as_object_mut().map(|o| o.remove("recalculate_late"));
            b
        };
        !rollup::recalculates(&stored) && rollup::recalculates(old) && without(old) == without(&stored)
    });
    if let Err(e) = api.store.meta_put(SERVICE, TASK, id, &stored.to_string()).await {
        return storage_error(e);
    }
    // A changed task starts again from its query's start.
    if !turned_off
        && let Err(e) = api.store.meta_put(SERVICE, STATUS, id, &json!({"saved": now_ms()}).to_string()).await
    {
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
    match load_status(api.store.as_ref(), &id).await {
        Ok(s) if s.get("statuses").is_some() => Json(public(s)).into_response(),
        Ok(_) => errors(StatusCode::NOT_FOUND, vec![format!("Status not found for id {id}")]),
        Err(e) => storage_error(e),
    }
}

/// A status without what only the scheduler needs.
fn public(mut s: J) -> J {
    if let Some(o) = s.as_object_mut() {
        o.remove("window_end");
        o.remove("saved");
    }
    s
}

/// KairoX extension: run a task now, with the late values noted so far.
pub async fn run_now(State(api): State<Ctx>, Path(id): Path<String>) -> Response {
    let body = match load(api.store.as_ref(), &id).await {
        Ok(Some(t)) => t,
        Ok(None) => return not_found(&id),
        Err(e) => return storage_error(e),
    };
    let store = crate::live::store(&api);
    let ran = async {
        let s = run_task(&store, &id, &body, None).await?;
        if rollup::recalculates(&body) && recalculate(&store, &id, &body, true).await? > 0 {
            return load_status(store.as_ref(), &id).await;
        }
        Ok(s)
    };
    match ran.await {
        Ok(s) => Json(public(s)).into_response(),
        Err(e) => storage_error(e),
    }
}
