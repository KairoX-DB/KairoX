//! ISA-95 asset hierarchy API (`/api/v1/assets`). The model and its rules
//! are [`kairox_query::assets`].
//!
//! | Endpoint                               | Notes                                            |
//! |----------------------------------------|--------------------------------------------------|
//! | `GET    /api/v1/assets/levels`         | the ISA-95 levels and what may sit below each    |
//! | `GET    /api/v1/assets`                | every asset with its path; `?q=`, `?metric=`     |
//! | `POST   /api/v1/assets`                | create (write access)                            |
//! | `GET    /api/v1/assets/{id}`           | one asset, its path and children                 |
//! | `PUT    /api/v1/assets/{id}`           | replace: rename, move, re-level, bind (write)    |
//! | `DELETE /api/v1/assets/{id}`           | `?recursive=true` deletes everything below too   |
//! | `GET    /api/v1/assets/{id}/values`    | latest value of each bound series                |
//!
//! Binding a metric needs read access to it; bindings and values are shown
//! only for metrics the caller may read.

use crate::{AccessExt, Caller, Ctx, auth, errors, now_ms, parse_json, storage_error};
use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use kairox_auth::Permission;
use kairox_query::assets::{self, Asset, AssetError, AssetInput, LEVELS, Tree};
use kairox_storage::TagFilter;
use serde::Deserialize;
use serde_json::{Value as J, json};
use std::collections::HashMap;

/// Longest look-back for latest values: 31 days.
const MAX_LOOKBACK_SECS: i64 = 31 * 86_400;

fn asset_error(e: AssetError) -> Response {
    match e {
        AssetError::Invalid(m) => errors(StatusCode::BAD_REQUEST, vec![m]),
        AssetError::NotFound(m) => errors(StatusCode::NOT_FOUND, vec![m]),
        AssetError::Conflict(m) => errors(StatusCode::CONFLICT, vec![m]),
        AssetError::Storage(e) => storage_error(e),
    }
}

/// The asset without bindings to metrics the caller may not read.
fn shown(access: &AccessExt, a: &Asset) -> Asset {
    let mut a = a.clone();
    if let Some(x) = access {
        a.bindings.retain(|b| x.sees(vec![b.metric.clone()]));
    }
    a
}

/// An asset as returned: the stored record plus its place in the tree.
fn view(tree: &Tree, a: &Asset) -> J {
    let mut v = serde_json::to_value(a).unwrap_or_default();
    v["path"] = json!(tree.path(&a.id));
    v["children"] = json!(tree.children(Some(&a.id)).count());
    v
}

pub async fn levels() -> Json<J> {
    let list: Vec<J> = LEVELS
        .iter()
        .map(|l| {
            let below: Vec<&str> = LEVELS.iter().filter(|c| l.allows(**c)).map(|c| c.id()).collect();
            json!({"id": l.id(), "label": l.label(), "rank": l.rank(), "description": l.description(), "children": below})
        })
        .collect();
    Json(json!({"levels": list}))
}

#[derive(Deserialize)]
pub struct ListQuery {
    /// Text in the name, path, description, an attribute or a bound metric.
    q: Option<String>,
    /// Only assets with a binding to this metric.
    metric: Option<String>,
}

pub async fn list(State(api): State<Ctx>, access: AccessExt, Query(lq): Query<ListQuery>) -> Response {
    let tree = match assets::load(api.store.as_ref()).await {
        Ok(t) => t,
        Err(e) => return storage_error(e),
    };
    let needle = lq.q.as_deref().map(str::to_lowercase).filter(|s| !s.is_empty());
    let mut out: Vec<(String, J)> = tree
        .assets
        .values()
        .map(|a| shown(&access, a))
        .filter(|a| lq.metric.as_ref().is_none_or(|m| a.bindings.iter().any(|b| &b.metric == m)))
        .map(|a| (tree.path(&a.id), a))
        .filter(|(path, a)| {
            let Some(n) = &needle else { return true };
            path.to_lowercase().contains(n)
                || a.description.to_lowercase().contains(n)
                || a.attributes.iter().any(|(k, v)| k.to_lowercase().contains(n) || v.to_lowercase().contains(n))
                || a.bindings.iter().any(|b| b.metric.to_lowercase().contains(n) || b.name.to_lowercase().contains(n))
        })
        .map(|(path, a)| (path, view(&tree, &a)))
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Json(json!({"assets": out.into_iter().map(|(_, v)| v).collect::<Vec<_>>()})).into_response()
}

pub async fn get_one(State(api): State<Ctx>, access: AccessExt, Path(id): Path<String>) -> Response {
    let tree = match assets::load(api.store.as_ref()).await {
        Ok(t) => t,
        Err(e) => return storage_error(e),
    };
    let Some(a) = tree.assets.get(&id) else {
        return errors(StatusCode::NOT_FOUND, vec![format!("no asset {id}")]);
    };
    let mut v = view(&tree, &shown(&access, a));
    let mut kids: Vec<&Asset> = tree.children(Some(&id)).collect();
    kids.sort_by(|x, y| x.name.cmp(&y.name));
    v["children"] =
        json!(kids.iter().map(|c| json!({"id": c.id, "name": c.name, "level": c.level})).collect::<Vec<_>>());
    Json(v).into_response()
}

fn parse_input(body: &Bytes) -> Result<AssetInput, Response> {
    let b = parse_json(body)?;
    serde_json::from_value(b).map_err(|e| errors(StatusCode::BAD_REQUEST, vec![format!("invalid asset: {e}")]))
}

/// The caller must be able to read every metric it binds.
fn check_bindings(access: &AccessExt, input: &AssetInput) -> Result<(), Response> {
    auth::check_access(access, input.bindings.iter().map(|b| b.metric.as_str()), Permission::Read)
}

fn who(caller: Caller) -> String {
    caller.map(|axum::Extension(p)| crate::jobs::owner(&p)).unwrap_or_else(|| "anonymous".into())
}

pub async fn create(State(api): State<Ctx>, caller: Caller, access: AccessExt, body: Bytes) -> Response {
    let input = match parse_input(&body) {
        Ok(i) => i,
        Err(r) => return r,
    };
    if let Err(r) = check_bindings(&access, &input) {
        return r;
    }
    let _guard = api.asset_lock.lock().await;
    match assets::create(api.store.as_ref(), input, &who(caller), now_ms()).await {
        Ok(a) => {
            let target = a.id.clone();
            auth::noted((StatusCode::CREATED, Json(a)).into_response(), Some(target), "")
        }
        Err(e) => asset_error(e),
    }
}

pub async fn update(
    State(api): State<Ctx>,
    caller: Caller,
    access: AccessExt,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let mut input = match parse_input(&body) {
        Ok(i) => i,
        Err(r) => return r,
    };
    if let Err(r) = check_bindings(&access, &input) {
        return r;
    }
    let _guard = api.asset_lock.lock().await;
    // The caller sends the asset as it sees it: keep the bindings it does
    // not see.
    if let Some(x) = &access {
        match assets::load(api.store.as_ref()).await {
            Ok(tree) => {
                if let Some(a) = tree.assets.get(&id) {
                    input.bindings.extend(a.bindings.iter().filter(|b| !x.sees(vec![b.metric.clone()])).cloned());
                }
            }
            Err(e) => return storage_error(e),
        }
    }
    match assets::update(api.store.as_ref(), &id, input, &who(caller), now_ms()).await {
        Ok(a) => Json(shown(&access, &a)).into_response(),
        Err(e) => asset_error(e),
    }
}

#[derive(Deserialize)]
pub struct DeleteQuery {
    #[serde(default)]
    recursive: bool,
}

pub async fn remove(State(api): State<Ctx>, Path(id): Path<String>, Query(q): Query<DeleteQuery>) -> Response {
    let _guard = api.asset_lock.lock().await;
    match assets::delete(api.store.as_ref(), &id, q.recursive).await {
        Ok(ids) => {
            let detail = if ids.len() > 1 { format!("{} assets", ids.len()) } else { String::new() };
            auth::noted(Json(json!({"deleted": ids})).into_response(), Some(id), detail)
        }
        Err(e) => asset_error(e),
    }
}

#[derive(Deserialize)]
pub struct ValuesQuery {
    /// How far back to look for the latest value. Default 3600.
    lookback_secs: Option<i64>,
    /// Include the bindings of every asset below. Default false.
    #[serde(default)]
    descendants: bool,
}

/// Latest value of each bound series of an asset (and, with
/// `descendants=true`, of every asset below it).
pub async fn values(
    State(api): State<Ctx>,
    access: AccessExt,
    Path(id): Path<String>,
    Query(q): Query<ValuesQuery>,
) -> Response {
    let lookback = q.lookback_secs.unwrap_or(3600);
    if !(1..=MAX_LOOKBACK_SECS).contains(&lookback) {
        return errors(StatusCode::BAD_REQUEST, vec![format!("lookback_secs must be 1 to {MAX_LOOKBACK_SECS}")]);
    }
    let tree = match assets::load(api.store.as_ref()).await {
        Ok(t) => t,
        Err(e) => return storage_error(e),
    };
    if !tree.assets.contains_key(&id) {
        return errors(StatusCode::NOT_FOUND, vec![format!("no asset {id}")]);
    }
    let list: Vec<&Asset> = if q.descendants { tree.subtree(&id) } else { vec![&tree.assets[&id]] };
    let metrics: Vec<String> = list.iter().flat_map(|a| a.bindings.iter().map(|b| b.metric.clone())).collect();
    let readable: std::collections::HashSet<String> = match &access {
        Some(a) => a.readable(metrics).into_iter().collect(),
        None => metrics.into_iter().collect(),
    };
    let _slot = match crate::admission::query_slot(&api).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    let end = now_ms();
    let start = end - lookback * 1000;
    // Rules with tag conditions: only the series the caller may read.
    let store = auth::store_for(&access, &crate::live::store(&api));
    let mut out = Vec::new();
    // One read per (metric, tags) even if several bindings share it.
    let mut seen: HashMap<(String, Vec<(String, String)>), J> = HashMap::new();
    for a in list {
        for b in &a.bindings {
            let mut row = json!({
                "asset": a.id, "path": tree.path(&a.id), "binding": b.name, "metric": b.metric,
                "tags": b.tags, "unit": b.unit,
            });
            // With tag conditions: a binding whose series all lie outside
            // the caller's rules is shown as forbidden too.
            let outside = || {
                access.as_ref().is_some_and(|a| {
                    a.by_series() && {
                        let f = TagFilter { tags: b.tags.iter().map(|(k, v)| (k.clone(), vec![v.clone()])).collect() };
                        a.security.series_scope(&a.principal, &b.metric, Permission::Read).narrow(&f).is_empty()
                    }
                })
            };
            if !readable.contains(&b.metric) {
                // Not even its name is shown.
                continue;
            }
            if outside() {
                row["forbidden"] = json!(true);
                out.push(row);
                continue;
            }
            let key = (b.metric.clone(), b.tags.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
            if !seen.contains_key(&key) {
                let mut f = TagFilter::all();
                for (k, v) in &b.tags {
                    f.tags.insert(k.clone(), vec![v.clone()]);
                }
                let latest = match store.scan(&b.metric, start, end, &f).await {
                    // The newest point over every matching series.
                    Ok(found) => found
                        .iter()
                        .filter_map(|s| s.points.last().map(|p| (p, s.tags.clone())))
                        .max_by_key(|(p, _)| p.ts)
                        .map(|(p, tags)| json!({"timestamp": p.ts, "value": p.value, "quality": p.quality.as_str(), "series": tags}))
                        .unwrap_or(J::Null),
                    Err(e) => return storage_error(e),
                };
                seen.insert(key.clone(), latest);
            }
            row["latest"] = seen[&key].clone();
            out.push(row);
        }
    }
    Json(json!({"values": out, "lookback_secs": lookback})).into_response()
}
