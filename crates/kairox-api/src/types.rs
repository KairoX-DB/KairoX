//! Declared value types (`/api/v1/types`). A type is applied when values are
//! read; it never refuses or changes a stored value.

use crate::{AccessExt, Ctx, errors, parse_json, storage_error};
use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use kairox_query::types::{self, Rule};
use serde_json::json;

pub async fn list(State(api): State<Ctx>) -> Response {
    match types::rules(api.store.as_ref()).await {
        Ok(r) => Json(json!({"types": r})).into_response(),
        Err(e) => storage_error(e),
    }
}

/// `{"metric": "plant1.*", "type": "number"}`
pub async fn put(State(api): State<Ctx>, body: Bytes) -> Response {
    let rule: Rule = match parse_json(&body).map(serde_json::from_value) {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => return errors(StatusCode::BAD_REQUEST, vec![format!("invalid type: {e}")]),
        Err(r) => return r,
    };
    match types::declare(api.store.as_ref(), &rule).await {
        Ok(()) => Json(rule).into_response(),
        Err(e) => storage_error(e),
    }
}

pub async fn remove(State(api): State<Ctx>, Path(metric): Path<String>) -> Response {
    match api.store.meta_delete(types::SERVICE, types::KEY, &metric).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => storage_error(e),
    }
}

/// The kinds a metric holds and the values that do not fit.
pub async fn seen(State(api): State<Ctx>, access: AccessExt, Path(metric): Path<String>) -> Response {
    if let Some(a) = &access
        && !a.sees(vec![metric.clone()])
    {
        return errors(StatusCode::FORBIDDEN, vec!["not allowed to read this metric".into()]);
    }
    match types::seen(api.store.as_ref(), &metric).await {
        Ok(j) => Json(j).into_response(),
        Err(e) => storage_error(e),
    }
}
