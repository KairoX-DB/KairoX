//! Events and alarms, saved by the optional KairoX Events add-on (ADR 0025).
//!
//! | Endpoint                           | Needs | |
//! |------------------------------------|-------|-|
//! | `POST   /api/v1/events`            | write | save events |
//! | `POST   /api/v1/events/query`      | read  | search them |
//! | `POST   /api/v1/events/count`      | read  | count them |
//! | `GET    /api/v1/events/streams`    | read  | the streams the caller may see |
//! | `PUT    /api/v1/events/streams/{s}`| admin | how long a stream is kept |
//! | `POST   /api/v1/alarms`            | write | save steps of alarms |
//! | `POST   /api/v1/alarms/active`     | read  | the alarms that are open now |
//! | `POST   /api/v1/alarms/query`      | read  | search the steps |
//! | `POST   /api/v1/alarms/history`    | read  | one alarm: its steps, how long, who |
//! | `GET    /api/v1/events/addon`      | read  | is the add-on here, and how is it |
//! | `POST   /api/v1/events/addon`      | admin | install, update or configure it |
//! | `DELETE /api/v1/events/addon`      | admin | remove it |
//!
//! KairoX checks the caller and passes the request on to the add-on, which
//! listens on this server only and trusts whoever has the shared token. The
//! access rules are the metric rules: stream `boiler01` is checked under
//! the name `event:boiler01`, so a rule for `event:*` covers every stream
//! and a rule for `*` covers events too. Alarms use the rules of their stream:
//! every step of an alarm is an event of it.
//!
//! Each saved event is also one point of the metric [`METRIC`], so it can be
//! charted like any reading. The add-on has the full record.

use crate::{AccessExt, Caller, Ctx, auth, errors, parse_json};
use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use kairox_auth::Permission;
use kairox_cluster::membership::EventsCopy;
use kairox_core::{Error, Point, Tags, Value as Reading, WriteBatch};
use kairox_helper::events::Install;
use kairox_jobs::events::{EventFiles, Rows};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;
use utoipa::ToSchema;

/// Where the add-on listens unless configured otherwise.
pub const DEFAULT_URL: &str = "http://127.0.0.1:8094";
/// When the events of a request were received (microseconds since 1970).
const RECEIVED: &str = "x-kairox-received";
/// What the name of a stream starts with in access rules.
pub const RULE_PREFIX: &str = "event:";
pub use kairox_ingest::compression::EVENTS_METRIC as METRIC;
const DEFAULT_BUFFER_MB: u32 = 2048;

/// The Cassandra the add-on saves to, which is KairoX's own.
#[derive(Clone)]
pub struct Database {
    pub cassandra: Vec<String>,
    pub keyspace: String,
    pub datacenter: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
}

/// How KairoX reaches the add-on and what it installs it with.
pub struct Events {
    url: String,
    token: String,
    /// Why it can't be installed from here, or what to install it with.
    database: Result<Database, String>,
    http: reqwest::Client,
}

impl Events {
    pub fn new(url: String, token: String, database: Result<Database, String>) -> Events {
        // Never through a proxy: the add-on is on this server.
        let http = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(60)).build().unwrap_or_default();
        Events { url: url.trim_end_matches('/').to_string(), token, database, http }
    }

    async fn call(&self, method: Method, path: &str, body: Option<&Value>) -> Result<(StatusCode, Bytes), String> {
        self.send(method, path, body.map(|b| b.to_string().into()), None).await.map(|(code, _, b)| (code, b))
    }

    /// Ask the add-on. `received` marks a copy of what another server
    /// received then; the answer has the same for events that wait.
    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Bytes>,
        received: Option<&str>,
    ) -> Result<(StatusCode, Option<String>, Bytes), String> {
        let mut r = self.http.request(method, format!("{}{path}", self.url)).bearer_auth(&self.token);
        if let Some(b) = body {
            r = r.header(header::CONTENT_TYPE, "application/json").body(b);
        }
        if let Some(t) = received {
            r = r.header(RECEIVED, t);
        }
        let r = r
            .send()
            .await
            .map_err(|e| if e.is_timeout() { "it does not answer in time" } else { "it is not running" })?;
        let status = r.status();
        let received = r.headers().get(RECEIVED).and_then(|v| v.to_str().ok()).map(str::to_string);
        Ok((status, received, r.bytes().await.map_err(|e| e.to_string())?))
    }

    /// Save events that another server could not get into Cassandra yet.
    pub(crate) async fn save_copy(&self, c: EventsCopy) -> Result<(), String> {
        let path = format!("/{}", c.list);
        let (code, _, body) = self.send(Method::POST, &path, Some(c.body.into()), Some(&c.received)).await?;
        if code.is_success() { Ok(()) } else { Err(problem(code, &body)) }
    }

    async fn status(&self) -> Option<AddonStatus> {
        let ask = tokio::time::timeout(Duration::from_secs(15), self.call(Method::GET, "/status", None));
        let (code, body) = ask.await.ok()?.ok()?;
        code.is_success().then(|| serde_json::from_slice(&body).ok()).flatten()
    }
}

/// What an answer of the add-on that is not a success says.
fn problem(code: StatusCode, body: &[u8]) -> String {
    let v: Value = serde_json::from_slice(body).unwrap_or_default();
    let list: Vec<&str> = v["errors"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if list.is_empty() { format!("KairoX Events answered {code}") } else { list.join("; ") }
}

/// Exports and imports of events, page by page.
#[async_trait::async_trait]
impl EventFiles for Events {
    async fn streams(&self) -> kairox_core::Result<Vec<String>> {
        let v = self.ask(Method::GET, "/events/streams", None).await?;
        Ok(v["streams"].as_array().into_iter().flatten().filter_map(|s| s["name"].as_str()).map(Into::into).collect())
    }

    async fn export(&self, stream: &str, start: i64, end: i64, after: Option<&str>) -> kairox_core::Result<Rows> {
        let filter = json!({"streams": [stream], "from": start * 1000, "to": end * 1000 + 999});
        let q = json!({"filter": filter, "limit": 2000, "after": after});
        let mut v = self.ask(Method::POST, "/events/export", Some(&q)).await?;
        let Value::Array(rows) = v["rows"].take() else {
            return Err(Error::Storage("KairoX Events sent no rows".into()));
        };
        Ok((rows, v["next"].as_str().map(str::to_string)))
    }

    async fn import(&self, rows: &[Value], dry_run: bool) -> kairox_core::Result<Vec<(usize, String)>> {
        let v = self.ask(Method::POST, "/events/import", Some(&json!({"rows": rows, "dry_run": dry_run}))).await?;
        let one = |r: &Value| (r["row"].as_u64().unwrap_or(0) as usize, r["error"].as_str().unwrap_or("").to_string());
        Ok(v["rejected"].as_array().into_iter().flatten().map(one).collect())
    }
}

impl Events {
    /// [`Events::call`] for jobs: the answer, or an error that says whether
    /// to try again.
    async fn ask(&self, method: Method, path: &str, body: Option<&Value>) -> kairox_core::Result<Value> {
        let (code, b) =
            self.call(method, path, body).await.map_err(|e| Error::Unavailable(format!("KairoX Events: {e}")))?;
        match code {
            c if c.is_success() => {
                serde_json::from_slice(&b).map_err(|e| Error::Storage(format!("KairoX Events: {e}")))
            }
            StatusCode::SERVICE_UNAVAILABLE => Err(Error::Unavailable(problem(code, &b))),
            StatusCode::NOT_FOUND => Err(Error::Storage(
                "this version of KairoX Events can't export or import; update it on the Events page, under Add-on"
                    .into(),
            )),
            _ => Err(Error::Storage(problem(code, &b))),
        }
    }
}

/// Is an event add-on set up on this node? `None` in embedded use.
fn addon(api: &Ctx) -> Result<&Events, Response> {
    api.events.get().map(Arc::as_ref).ok_or_else(not_installed)
}

fn not_installed() -> Response {
    unavailable(
        "KairoX Events is not installed or not running on this server; an administrator can install it on the Events page",
    )
}

/// 503, so that senders keep their events and try again.
fn unavailable(why: &str) -> Response {
    errors(StatusCode::SERVICE_UNAVAILABLE, vec![why.into()])
}

/// Give events that wait for Cassandra to another server of the cluster, so
/// that they outlive this one's disk. `None`: there is no cluster, or it
/// keeps no copies of waiting data.
async fn copy(api: &Ctx, c: EventsCopy) -> Option<Result<String, String>> {
    let cluster = api.cluster().filter(|c| c.config().replicate_wal)?;
    let r = cluster.copy_events(c).await;
    if let Err(e) = &r {
        tracing::warn!("events wait for Cassandra on this server only: {e}");
    }
    Some(r)
}

/// The answer "waiting", with the server that has a copy.
fn with_copy(answer: Bytes, copied: Option<Result<String, String>>) -> Response {
    let mut v: Value = serde_json::from_slice(&answer).unwrap_or_default();
    match (v.as_object_mut(), copied) {
        (Some(o), Some(Ok(node))) => drop(o.insert("copied_to".into(), node.into())),
        (Some(o), Some(Err(why))) => drop(o.insert("not_copied".into(), why.into())),
        _ => {}
    }
    (StatusCode::ACCEPTED, Json(v)).into_response()
}

/// Ask the add-on and return its answer as it is.
async fn forward(e: &Events, method: Method, path: &str, body: Option<&Value>) -> Response {
    passed_on(path, e.call(method, path, body).await)
}

fn passed_on(path: &str, answer: Result<(StatusCode, Bytes), String>) -> Response {
    match answer {
        Err(why) if why.contains("not running") => not_installed(),
        Err(why) => unavailable(&format!("KairoX Events: {why}")),
        Ok((StatusCode::NOT_FOUND, _)) if path.starts_with("/alarms") => {
            unavailable("this version of KairoX Events can't save alarms; update it on the Events page, under Add-on")
        }
        // Our token, not the caller's: they can't fix it by signing in.
        Ok((StatusCode::UNAUTHORIZED, _)) => {
            unavailable("KairoX Events does not accept this server's token; install it again on the Events page")
        }
        Ok((code, body)) => (code, [(header::CONTENT_TYPE, "application/json")], body).into_response(),
    }
}

fn check(access: &AccessExt, streams: &BTreeSet<String>, perm: Permission) -> Result<(), Response> {
    let names: Vec<String> = streams.iter().map(|s| format!("{RULE_PREFIX}{s}")).collect();
    auth::check_access(access, names.iter().map(String::as_str), perm)
}

/// The streams the caller may read.
///
/// `partial`: without Cassandra, those with events that wait for it.
async fn readable(e: &Events, access: &AccessExt, partial: bool) -> Result<Vec<Value>, Response> {
    let path = if partial { "/events/streams?partial=true" } else { "/events/streams" };
    let r = e.call(Method::GET, path, None).await;
    let list = match &r {
        Ok((StatusCode::OK, b)) => {
            serde_json::from_slice::<Value>(b).ok().and_then(|v| v["streams"].as_array().cloned())
        }
        _ => None,
    };
    // Any other answer explains itself.
    let Some(list) = list else { return Err(forward(e, Method::GET, path, None).await) };
    let Some(a) = access else { return Ok(list) };
    let name = |s: &Value| format!("{RULE_PREFIX}{}", s["name"].as_str().unwrap_or_default());
    let allowed: BTreeSet<String> = a.readable(list.iter().map(name).collect()).into_iter().collect();
    Ok(list.into_iter().filter(|s| allowed.contains(&name(s))).collect())
}

/// Milliseconds since 1970 of an event's `time`, which the add-on takes as
/// microseconds or as ISO 8601 text.
fn event_ms(time: &Value) -> Option<i64> {
    match time {
        Value::String(s) => s.parse::<jiff::Timestamp>().ok().map(|t| t.as_microsecond()),
        t => t.as_i64(),
    }
    .map(|micros| micros.div_euclid(1000))
}

/// One point with the value 1 for each event. The tags are the fields with
/// few different values: an id or a message would make a series per event.
/// A step of an alarm has the category `alarm`, and its action as a tag.
fn points(events: &[Value], stream: Option<&str>, alarms: bool) -> Vec<WriteBatch> {
    let mut series: BTreeMap<Tags, BTreeSet<i64>> = BTreeMap::new();
    for e in events {
        let Some(ms) = event_ms(&e["time"]) else { continue };
        let mut tags = Tags::new();
        for name in ["stream", "type", "category", "source", "severity", "action"] {
            let text = match &e[name] {
                _ if name == "category" && alarms => "alarm".into(),
                _ if name == "action" && !alarms => continue,
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ if name == "stream" => stream.unwrap_or_default().to_string(),
                _ => continue,
            };
            if !text.is_empty() {
                tags.insert(name.into(), text);
            }
        }
        series.entry(tags).or_default().insert(ms);
    }
    let batch = |(tags, times): (Tags, BTreeSet<i64>)| WriteBatch {
        name: METRIC.into(),
        tags,
        points: times.into_iter().map(|t| Point::new(t, Reading::Long(1))).collect(),
    };
    series.into_iter().map(batch).collect()
}

pub async fn save(api: State<Ctx>, caller: Caller, access: AccessExt, body: Bytes) -> Response {
    save_list(api, caller, access, body, "events").await
}

pub async fn save_alarms(api: State<Ctx>, caller: Caller, access: AccessExt, body: Bytes) -> Response {
    save_list(api, caller, access, body, "alarms").await
}

/// Save `events` or `alarms`. The streams they name need write access.
async fn save_list(
    State(api): State<Ctx>,
    caller: Caller,
    access: AccessExt,
    body: Bytes,
    list: &'static str,
) -> Response {
    let who = caller.map_or_else(|| "anonymous".into(), |p| p.0.label());
    match parse_json(&body) {
        Ok(body) => save_json(&api, &who, &access, &body, list).await,
        Err(r) => r,
    }
}

/// [`save_list`] of a parsed request; also the gRPC connector API's way in.
pub(crate) async fn save_json(api: &Ctx, who: &str, access: &AccessExt, body: &Value, list: &'static str) -> Response {
    let run = async {
        let e = addon(api)?;
        let top = body.get("stream").and_then(Value::as_str);
        let events = body.as_array().or_else(|| body.get(list).and_then(Value::as_array));
        let Some(events) = events else {
            return Err(errors(
                StatusCode::BAD_REQUEST,
                vec![format!("send a list of {list}, or {{\"stream\": \"name\", \"{list}\": [...]}}")],
            ));
        };
        // An event that names no stream anywhere is refused by the add-on.
        let streams = events.iter().filter_map(|e| e.get("stream").and_then(Value::as_str).or(top));
        check(access, &streams.map(str::to_string).collect(), Permission::Write)?;
        if let Some(a) = access {
            api.quotas.ingest(who, &a.security.limits_of(&a.principal), events.len())?;
        }
        // Sent on as parsed here, so both sides read the same streams in it.
        let sent = Bytes::from(body.to_string());
        let answer = match e.send(Method::POST, &format!("/{list}"), Some(sent.clone()), None).await {
            Ok((StatusCode::ACCEPTED, Some(received), answer)) => {
                let copied = copy(api, EventsCopy { list: list.into(), received, body: sent.to_vec() }).await;
                with_copy(answer, copied)
            }
            r => passed_on(&format!("/{list}"), r.map(|(code, _, b)| (code, b))),
        };
        // Only what the add-on took. Written again when the sender repeats
        // the request, which replaces the same points.
        if answer.status().is_success() && api.setting("events.metric") != Value::Bool(false) {
            match api.ingest(points(events, top, list == "alarms")).await {
                Ok(_) => {}
                Err(e) if e.is_transient() => {
                    return Err(unavailable(&format!(
                        "the {list} are saved, but not yet in the metric {METRIC}: {e}. Send them again"
                    )));
                }
                // Sending again would not help, and the events are safe.
                Err(e) => tracing::warn!("{list} are saved but missing in the metric {METRIC}: {e}"),
            }
        }
        Ok(answer)
    };
    run.await.unwrap_or_else(|r: Response| r)
}

pub async fn query(state: State<Ctx>, caller: Caller, access: AccessExt, body: Bytes) -> Response {
    read(state, caller, access, body, "/events/query").await
}

pub async fn count(state: State<Ctx>, caller: Caller, access: AccessExt, body: Bytes) -> Response {
    read(state, caller, access, body, "/events/count").await
}

/// The open alarms.
pub async fn active_alarms(state: State<Ctx>, caller: Caller, access: AccessExt, body: Bytes) -> Response {
    read(state, caller, access, body, "/alarms/active").await
}

pub async fn query_alarms(state: State<Ctx>, caller: Caller, access: AccessExt, body: Bytes) -> Response {
    read(state, caller, access, body, "/alarms/query").await
}

/// The steps of one alarm. It names its stream beside itself.
pub async fn alarm_history(State(api): State<Ctx>, caller: Caller, access: AccessExt, body: Bytes) -> Response {
    let run = async {
        let e = addon(&api)?;
        let body = parse_json(&body)?;
        let Some(stream) = body["stream"].as_str() else {
            return Err(errors(StatusCode::BAD_REQUEST, vec!["send {\"stream\": \"...\", \"alarm\": \"...\"}".into()]));
        };
        check(&access, &BTreeSet::from([stream.to_string()]), Permission::Read)?;
        let who = caller.map_or_else(|| "anonymous".into(), |p| p.0.label());
        let _one = api.quotas.start_query(&who, &crate::limits_of(&access))?;
        Ok(forward(e, Method::POST, "/alarms/history", Some(&body)).await)
    };
    run.await.unwrap_or_else(|r: Response| r)
}

/// Search or count. Without streams in the filter: every one the caller may
/// read.
async fn read(State(api): State<Ctx>, caller: Caller, access: AccessExt, body: Bytes, path: &str) -> Response {
    let run = async {
        let e = addon(&api)?;
        let bad = |m: &str| errors(StatusCode::BAD_REQUEST, vec![m.into()]);
        let mut body = parse_json(&body)?;
        let partial = body["partial"] == true;
        let Some(o) = body.as_object_mut() else { return Err(bad("send {\"filter\": {...}}")) };
        let filter = o.entry("filter").or_insert_with(|| json!({}));
        let Some(filter) = filter.as_object_mut() else { return Err(bad("filter must be an object")) };
        let mut streams = BTreeSet::new();
        for s in match filter.get("streams") {
            None => &[][..],
            Some(Value::Array(l)) => l,
            Some(_) => return Err(bad("streams must be a list of names")),
        } {
            streams.insert(s.as_str().ok_or_else(|| bad("streams must be a list of names"))?.to_string());
        }
        if streams.is_empty() {
            let all = readable(e, &access, partial).await?;
            streams = all.iter().filter_map(|s| s["name"].as_str()).map(str::to_string).collect();
            if streams.is_empty() {
                let mut empty = json!({"events": [], "alarms": [], "total": 0, "buckets": [], "next": null, "read": 0, "waiting": 0, "partial": false});
                // With the database away, only streams of waiting events have
                // a name: nothing found does not mean that nothing is there.
                if partial && !e.status().await.is_some_and(|s| s.cassandra) {
                    empty["partial"] = true.into();
                    empty["problem"] =
                        "Cassandra can't be reached: only events that wait for it could be searched".into();
                }
                return Ok(Json(empty).into_response());
            }
        } else {
            check(&access, &streams, Permission::Read)?;
        }
        filter.insert("streams".into(), json!(streams));
        let who = caller.map_or_else(|| "anonymous".into(), |p| p.0.label());
        let _one = api.quotas.start_query(&who, &crate::limits_of(&access))?;
        Ok(forward(e, Method::POST, path, Some(&body)).await)
    };
    run.await.unwrap_or_else(|r: Response| r)
}

pub async fn streams(State(api): State<Ctx>, access: AccessExt) -> Response {
    let run = async { readable(addon(&api)?, &access, false).await };
    match run.await {
        Ok(list) => Json(json!({ "streams": list })).into_response(),
        Err(r) => r,
    }
}

pub async fn set_stream(State(api): State<Ctx>, Path(stream): Path<String>, body: Bytes) -> Response {
    let run = async {
        let e = addon(&api)?;
        let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
        // It becomes part of the address.
        if stream.is_empty() || !stream.chars().all(ok) || stream.chars().all(|c| c == '.') {
            return Err(errors(StatusCode::BAD_REQUEST, vec![format!("not a stream name: {stream:?}")]));
        }
        let body = parse_json(&body)?;
        let r = forward(e, Method::PUT, &format!("/events/streams/{stream}"), Some(&body)).await;
        Ok(auth::noted(r, Some(stream), body.to_string()))
    };
    run.await.unwrap_or_else(|r: Response| r)
}

/// What the add-on says about itself.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct AddonStatus {
    pub version: String,
    /// It reaches Cassandra.
    pub cassandra: bool,
    pub problem: Option<String>,
    /// Events on this server's disk that Cassandra does not have yet.
    pub waiting: u64,
    /// Those that a search does not find: they no longer fit in its memory.
    #[serde(default)]
    pub not_searched: u64,
}

/// The container, as the storage helper sees it.
#[derive(Debug, Serialize, ToSchema)]
pub struct AddonContainer {
    pub installed: bool,
    pub running: bool,
    /// The version that was asked for, such as `latest`.
    pub version: String,
    pub buffer_mb: Option<u32>,
    /// The last install or removal: `kind`, `ok` and `message`.
    #[schema(value_type = Object)]
    pub job: Option<kairox_helper::Job>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Addon {
    /// Set while the add-on answers.
    pub status: Option<AddonStatus>,
    /// Only for administrators, where there is a storage helper.
    pub container: Option<AddonContainer>,
    /// Why it can't be installed from here. Only for administrators.
    pub cannot_install: Option<String>,
}

fn helper(e: &Events) -> Result<(kairox_helper::Client, &Database), String> {
    let db = e.database.as_ref().map_err(String::clone)?;
    let h = crate::storage_join::helper()
        .ok_or("there is no storage helper on this server, so KairoX can't start containers; see the docs for installing by hand")?;
    Ok((h, db))
}

#[utoipa::path(get, path = "/api/v1/events/addon", tag = "events",
    responses((status = 200, description = "The events add-on on this server", body = Addon)),
    security((), ("bearer" = []), ("basic" = [])))]
pub async fn addon_get(State(api): State<Ctx>, access: AccessExt) -> Json<Addon> {
    let mut a = Addon { status: None, container: None, cannot_install: None };
    let Some(e) = api.events.get() else { return Json(a) };
    a.status = e.status().await;
    if access.as_ref().is_none_or(|a| a.admin().is_ok()) {
        let c = match helper(e) {
            Ok((h, _)) => h.events().await,
            Err(e) => Err(e),
        };
        match c {
            Ok(s) => {
                a.container = Some(AddonContainer {
                    installed: s.installed,
                    running: s.running,
                    version: s.version,
                    buffer_mb: s.buffer_mb,
                    job: s.job,
                })
            }
            Err(e) => a.cannot_install = Some(e),
        }
    }
    Json(a)
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AddonInstall {
    /// Version to install. Default `latest`.
    pub version: Option<String>,
    /// Most disk space, in MB, for events waiting for Cassandra. Default 2048.
    pub buffer_mb: Option<u32>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AddonChange {
    pub message: String,
}

/// Install the add-on, or replace it with another version or setting.
/// Answers at once; `GET` shows when it is done.
#[utoipa::path(post, path = "/api/v1/events/addon", tag = "events", request_body = AddonInstall,
    responses((status = 202, description = "Started", body = AddonChange), (status = 409, description = "Can't be done now")),
    security((), ("bearer" = []), ("basic" = [])))]
pub async fn addon_install(State(api): State<Ctx>, body: Bytes) -> Response {
    let i: AddonInstall = match parse_json(&body).and_then(|b| {
        serde_json::from_value(b).map_err(|e| errors(StatusCode::BAD_REQUEST, vec![format!("invalid request: {e}")]))
    }) {
        Ok(i) => i,
        Err(r) => return r,
    };
    let Some(e) = api.events.get() else { return not_installed() };
    let version = i.version.unwrap_or_else(|| "latest".into());
    let r = async {
        let (h, db) = helper(e)?;
        let db = db.clone();
        h.events_install(&Install {
            version: version.clone(),
            token: e.token.clone(),
            cassandra: db.cassandra,
            keyspace: db.keyspace,
            datacenter: db.datacenter,
            username: db.username,
            password: db.password,
            buffer_mb: i.buffer_mb.unwrap_or(DEFAULT_BUFFER_MB),
        })
        .await
    };
    auth::noted(started(r.await), Some(version), "")
}

/// Remove the add-on. The saved events stay in Cassandra.
#[utoipa::path(delete, path = "/api/v1/events/addon", tag = "events",
    responses((status = 202, description = "Started", body = AddonChange), (status = 409, description = "Can't be done now")),
    security((), ("bearer" = []), ("basic" = [])))]
pub async fn addon_remove(State(api): State<Ctx>) -> Response {
    let Some(e) = api.events.get() else { return not_installed() };
    started(async { helper(e)?.0.events_remove().await }.await)
}

fn started(r: Result<String, String>) -> Response {
    match r {
        Ok(message) => (StatusCode::ACCEPTED, Json(AddonChange { message })).into_response(),
        Err(m) => errors(StatusCode::CONFLICT, vec![m]),
    }
}
