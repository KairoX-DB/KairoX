//! `POST /api/v1/datapoints/corrections`: correct values and keep the
//! originals; `POST /api/v1/datapoints/corrections/query`: read the
//! history. See [`kairox_query::corrections`].

use crate::{AccessExt, Caller, Ctx, auth, errors, now_ms, parse_json, storage_error};
use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use kairox_auth::Permission;
use kairox_query::corrections::{self, Author};
use kairox_storage::TagFilter;
use serde_json::{Value as J, json};

/// Longest `reason`, in bytes.
const MAX_REASON: usize = 4096;

pub async fn correct(
    State(api): State<Ctx>,
    caller: Caller,
    access: AccessExt,
    signature: Option<axum::Extension<kairox_auth::Signature>>,
    body: Bytes,
) -> Response {
    let body = match parse_json(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let reason = match body.get("reason") {
        None | Some(J::Null) => "",
        Some(J::String(s)) if s.len() <= MAX_REASON => s.as_str(),
        Some(_) => {
            return errors(StatusCode::BAD_REQUEST, vec![format!("reason must be text of at most {MAX_REASON} bytes")]);
        }
    };
    let batches = match api.parse_points(&body).await {
        Ok((_, refused)) if refused.points > 0 => {
            return errors(StatusCode::BAD_REQUEST, crate::type_locks::refusal(refused, 0));
        }
        Ok((b, _)) => b,
        Err(e) => return errors(StatusCode::BAD_REQUEST, e),
    };
    if let Some(e) = batches.iter().find_map(|b| corrections::check_name(&b.name).err()) {
        return errors(StatusCode::BAD_REQUEST, vec![e]);
    }
    if let Err(r) = auth::check_series(&access, batches.iter().map(|b| (b.name.as_str(), &b.tags)), Permission::Write) {
        return r;
    }
    if let Err(r) = api.check_ingest_rate(&access, &batches) {
        return r;
    }
    let by = caller.map(|axum::Extension(p)| crate::jobs::owner(&p)).unwrap_or_else(|| "anonymous".into());
    let signature = signature.and_then(|axum::Extension(s)| serde_json::to_value(s).ok());
    let who = Author { by: &by, reason, at: now_ms(), signature: signature.as_ref() };
    let mut corrected = 0;
    for b in batches {
        let name = b.name.clone();
        let r = corrections::apply(api.store.as_ref(), b, &who).await;
        api.cache.invalidate(&name);
        match r {
            Ok(n) => corrected += n,
            Err(e) => return storage_error(e),
        }
    }
    tracing::info!(by, corrected, reason, "values corrected");
    Json(json!({"corrected": corrected})).into_response()
}

pub async fn history(State(api): State<Ctx>, access: AccessExt, body: Bytes) -> Response {
    let body = match parse_json(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let Some(metric) = body.get("metric").and_then(J::as_str).filter(|m| !m.is_empty()) else {
        return errors(StatusCode::BAD_REQUEST, vec!["metric may not be empty".into()]);
    };
    if let Err(r) = auth::check_access(&access, [metric], Permission::Read) {
        return r;
    }
    let start = body.get("start_absolute").and_then(J::as_i64).unwrap_or(0);
    let end = body.get("end_absolute").and_then(J::as_i64).unwrap_or_else(now_ms);
    let mut filter = TagFilter::all();
    if let Some(tags) = body.get("tags") {
        let Some(tags) = tags.as_object() else {
            return errors(StatusCode::BAD_REQUEST, vec!["tags must be an object".into()]);
        };
        for (k, v) in tags {
            let vals: Vec<String> = match v {
                J::String(s) => vec![s.clone()],
                J::Array(a) => a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
                _ => return errors(StatusCode::BAD_REQUEST, vec![format!("tags.{k} must be a string or a list")]),
            };
            filter.tags.insert(k.clone(), vals);
        }
    }
    match corrections::history(api.store.as_ref(), metric, &filter, start, end).await {
        Ok(mut found) => {
            // Rules with tag conditions: only the series the caller may read.
            if let Some(a) = &access {
                let scope = a.security.series_scope(&a.principal, metric, Permission::Read);
                found.retain(|(tags, _)| scope.allows(tags));
            }
            let results: Vec<J> = found
                .into_iter()
                .map(|(tags, list)| {
                    let c: Vec<J> = list.into_iter().map(|(ts, h)| json!({"timestamp": ts, "history": h})).collect();
                    json!({"tags": tags, "corrections": c})
                })
                .collect();
            Json(json!({"metric": metric, "results": results})).into_response()
        }
        Err(e) => storage_error(e),
    }
}
