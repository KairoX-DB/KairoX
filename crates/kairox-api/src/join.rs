//! Adding a server to the cluster from the web UI (the Add a server stepper).
//!
//! Two locks guard every join: a one-time **join key** that only a server
//! already in the cluster issues, and an administrator: either on the new
//! server, choosing the cluster and typing its key there, or on a server of
//! the cluster, choosing the new server among those waiting with the key.
//!
//! | Endpoint | Where | Who | What |
//! |---|---|---|---|
//! | `POST   /api/v1/cluster/start`           | standalone server | admin  | turn on the cluster with this server as its first member, then restart |
//! | `POST   /api/v1/cluster/join-key`        | cluster member    | admin  | issue a new join key (cancels the old one) |
//! | `GET    /api/v1/cluster/join-key`        | cluster member    | admin  | the key in force, if any |
//! | `POST   /api/v1/cluster/find`            | cluster member    | admin  | servers waiting with that key: multicast search, or one address |
//! | `POST   /api/v1/cluster/add`             | cluster member    | admin  | send the chosen server the cluster's settings |
//! | `GET    /api/v1/cluster/about`           | cluster member    | anyone | the cluster's name and servers |
//! | `POST   /api/v1/cluster/join-request`    | cluster member    | anyone | "add me": the caller must wait with the key in force |
//! | `GET    /api/v1/cluster/nearby`          | new server        | admin  | clusters on the network: multicast search, or one address |
//! | `POST   /api/v1/cluster/join`            | new server        | admin  | join the chosen cluster with its key |
//! | `GET    /api/v1/cluster/joining`         | new server        | admin  | joining state |
//! | `POST   /api/v1/cluster/joining`         | new server        | admin  | wait to be added, with the key from the cluster |
//! | `DELETE /api/v1/cluster/joining`         | new server        | admin  | stop waiting |
//! | `POST   /api/v1/cluster/joining/hello`   | new server        | anyone | who is waiting, with proof of the key |
//! | `POST   /api/v1/cluster/joining/accept`  | new server        | anyone | the cluster's settings, sealed with the key |
//! | `POST   /api/v1/cluster/members/{id}/remove` | cluster member | admin | the server leaves (works alone again), or a down one is forgotten |
//! | `POST   /api/v1/cluster/members/{id}/role`   | cluster member | admin | the server takes another role and restarts |
//!
//! The key never travels. Both sides derive keys from it with Argon2id and a
//! fresh random salt per exchange, so a recorded exchange cannot be used to
//! guess it quickly: `hello` answers with a proof, `accept` carries the
//! cluster secret and storage login encrypted with AES-256-GCM.
//!
//! Waiting servers also answer a multicast search on [`GROUP`]:[`PORT`]
//! (UDP); a server is listed only when its proof matches the key in force.
//! Cluster members answer a second search there with the cluster's name and
//! servers, so a new server can list the clusters it could join.

use crate::{Api, errors};
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::password_hash::rand_core::{OsRng, RngCore};
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use utoipa::ToSchema;

type Ctx = Arc<Api>;

/// Multicast group and port of the join search.
pub const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 42, 99);
pub const PORT: u16 = 8093;
/// How long a join key is good for.
const KEY_TTL: Duration = Duration::from_secs(15 * 60);
/// Letters of a join key: no 0/O or 1/I to mix up.
const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const KEY_LEN: usize = 8;
/// Wrong keys from one address before it is blocked for [`BLOCK`].
const MAX_TRIES: u32 = 5;
const BLOCK: Duration = Duration::from_secs(10 * 60);
const FIND_PREFIX: &str = "KAIROX-FIND 1 ";
/// Search for clusters. Members answer at any time, so the search is padded
/// to [`CLUSTERS_LEN`] bytes: an answer is not much larger than the question,
/// and a forged sender address gains nothing.
const CLUSTERS_PREFIX: &str = "KAIROX-CLUSTERS 1 ";
const CLUSTERS_LEN: usize = 1024;
/// Longest name "Start a cluster" takes.
const MAX_NAME: usize = 64;
/// Servers named in one answer.
const MAX_SERVERS: usize = 12;

/// Join state of this server: the key it issued (as a cluster member), or
/// the key it waits with (as a new server).
#[derive(Default)]
pub struct JoinState {
    issued: Mutex<Option<Issued>>,
    waiting: Mutex<Option<Waiting>>,
    tries: Mutex<HashMap<IpAddr, (u32, Instant)>>,
    responder: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Why the last join did not go through, or what is left to do.
    problem: Mutex<Option<String>>,
    /// Held while a server is being added: a key adds one server only.
    adding: tokio::sync::Mutex<()>,
    /// This cluster's [`ClusterAbout::id`].
    cluster_mark: tokio::sync::OnceCell<String>,
}

struct Issued {
    key: String,
    until: Instant,
    expires_ms: i64,
}

#[derive(Clone)]
struct Waiting {
    key: String,
    since_ms: i64,
    joined: Option<String>,
    /// The cluster chosen on this server; none when it waits for any.
    cluster: Option<String>,
    /// Asking that cluster now.
    asking: bool,
    /// Tells this wait from a later one.
    attempt: [u8; 8],
}

impl Waiting {
    fn new(key: String, cluster: Option<String>) -> Waiting {
        let asking = cluster.is_some();
        Waiting { key, since_ms: now_ms(), joined: None, cluster, asking, attempt: random() }
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

fn random<const N: usize>() -> [u8; N] {
    std::array::from_fn(|_| OsRng.next_u32() as u8)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// A new join key, as `ABCD-EFGH`.
fn new_key() -> String {
    let b = random::<KEY_LEN>();
    let k: String = b.iter().map(|x| ALPHABET[*x as usize % ALPHABET.len()] as char).collect();
    format!("{}-{}", &k[..4], &k[4..])
}

/// A key as typed: case, spaces and dashes do not matter.
fn normalize(key: &str) -> String {
    key.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect()
}

/// Argon2id key from the join key and a salt (slow on purpose, off the async threads).
async fn derive(key: &str, salt: &[u8], purpose: &str) -> Result<[u8; 32], String> {
    let (key, mut salt) = (normalize(key), salt.to_vec());
    salt.extend_from_slice(purpose.as_bytes());
    tokio::task::spawn_blocking(move || {
        let mut out = [0u8; 32];
        argon2::Argon2::default()
            .hash_password_into(key.as_bytes(), &salt, &mut out)
            .map_err(|e| format!("key derivation: {e}"))?;
        Ok(out)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Proof that a waiting server holds the key: a hash of the derived key, the
/// challenge and what it says about itself.
async fn proof(key: &str, challenge: &[u8], name: &str) -> Result<String, String> {
    let k = derive(key, challenge, "kairox-join-hello").await?;
    let mut h = Sha256::new();
    h.update(k);
    h.update(challenge);
    h.update(name.as_bytes());
    Ok(hex(&h.finalize()))
}

pub(crate) fn bad(status: StatusCode, msg: impl Into<String>) -> Response {
    errors(status, vec![msg.into()])
}

impl Api {
    pub(crate) fn setting(&self, key: &str) -> Value {
        self.settings.get().and_then(|s| s.value(key)).unwrap_or(Value::Null)
    }

    pub(crate) fn setting_str(&self, key: &str) -> String {
        self.setting(key).as_str().unwrap_or_default().to_string()
    }

    /// Restart this process once it has shut down cleanly (after a join).
    pub fn request_restart(&self) {
        self.restart.store(true, std::sync::atomic::Ordering::SeqCst);
        self.restart_now.notify_one();
    }

    /// True when the process should start again after shutting down.
    pub fn restart_requested(&self) -> bool {
        self.restart.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// True when people stay signed in over that restart.
    pub fn restart_keeps_sessions(&self) -> bool {
        self.keep_sessions.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Resolves when a restart is asked for.
    pub async fn restart_wanted(&self) {
        self.restart_now.notified().await
    }
}

/// The name a server goes by: its cluster name, else the host name.
pub(crate) fn host_name(api: &Api) -> String {
    let id = api.setting_str("cluster.node_id");
    if !id.is_empty() {
        return id;
    }
    for v in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(h) = std::env::var(v)
            && !h.is_empty()
        {
            return h;
        }
    }
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "kairox".into())
}

pub(crate) fn port_of(addr: &str, default: u16) -> u16 {
    addr.rsplit_once(':').and_then(|(_, p)| p.parse().ok()).unwrap_or(default)
}

/// This host's address on the network that reaches `to` (no packet is sent).
fn local_ip_towards(to: IpAddr) -> Option<IpAddr> {
    let s = std::net::UdpSocket::bind(if to.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).ok()?;
    s.connect(SocketAddr::new(to, 9)).ok()?;
    s.local_addr().ok().map(|a| a.ip())
}

// ------------------------------------------------------------------ types

/// The join key in force on this server.
#[derive(Debug, Serialize, ToSchema)]
pub struct JoinKey {
    /// As `ABCD-EFGH`; type it on the new server.
    pub key: String,
    /// When it stops working, ms since the epoch.
    pub expires_ms: i64,
}

/// A server waiting to join, as it describes itself.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Candidate {
    pub name: String,
    /// Where its web API answers, `host:port`.
    pub address: String,
    pub version: String,
    pub cpus: usize,
    pub memory_total: u64,
    pub disk_total: u64,
    pub disk_used: u64,
    /// Waiting since, ms since the epoch.
    pub waiting_since_ms: i64,
    /// Its storage backend (`memory` or `cassandra`).
    pub storage: String,
    /// It has a certificate for the cluster port ([cluster.tls] set), needed to join a cluster that uses mutual TLS.
    #[serde(default)]
    pub cluster_tls: bool,
    /// A storage helper runs next to its Cassandra, so that Cassandra can join the storage cluster.
    #[serde(default)]
    pub storage_helper: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct Hello {
    #[serde(flatten)]
    who: Candidate,
    /// Port of its web API, for a reply to a multicast search.
    http_port: u16,
    proof: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct HelloBody {
    /// 16 random bytes, hex.
    pub challenge: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct FindBody {
    /// Ask this address (`host` or `host:port`) instead of searching the local network.
    #[serde(default)]
    pub address: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FindResult {
    /// Servers waiting with the key in force.
    pub servers: Vec<Candidate>,
    /// Servers that answered but wait with another key (never listed by name).
    pub other_key: usize,
    /// What went wrong asking a typed address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct AddBody {
    /// The candidate's `address` from the search.
    pub address: String,
    /// `all` (Full), `ingest` (Write-only) or `query` (Read-only).
    pub role: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AddResult {
    /// The new server's name in the cluster.
    pub node_id: String,
    /// Its own Cassandra joins the storage cluster too.
    pub storage_joins: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct WaitBody {
    /// The join key from a server already in the cluster.
    pub key: String,
}

/// This server's joining state.
#[derive(Debug, Serialize, ToSchema)]
pub struct JoiningView {
    /// Already in a cluster: nothing to join.
    pub in_cluster: bool,
    pub waiting: bool,
    pub since_ms: Option<i64>,
    /// Set once a cluster sent its settings; the server then restarts.
    pub joined_as: Option<String>,
    /// Storage backend; a cluster needs Cassandra on the server that adds this one.
    pub storage: String,
    /// This server's name.
    pub name: String,
    /// The cluster it asked to join, when one was chosen.
    pub cluster: Option<String>,
    /// Asking that cluster now.
    pub asking: bool,
    /// Why the last join did not go through, or what is left to do.
    pub problem: Option<String>,
}

/// What a cluster member tells anyone who asks: enough to choose a cluster.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ClusterAbout {
    /// The cluster's name.
    pub cluster: String,
    /// Tells clusters of the same name apart; equal on every member.
    pub id: String,
    /// The member that answers.
    pub server: String,
    /// Port of its web API.
    pub http_port: u16,
    /// Its web API uses HTTPS.
    pub https: bool,
    pub version: String,
    /// Members that are up (at most 12 are named).
    pub servers: Vec<NearbyServer>,
    pub server_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NearbyServer {
    pub name: String,
    /// Where its web API answers, `host:port`.
    pub address: String,
}

/// A cluster this server could join.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct NearbyCluster {
    pub name: String,
    /// Tells clusters of the same name apart.
    pub id: String,
    pub version: String,
    pub https: bool,
    pub servers: Vec<NearbyServer>,
    /// Servers in the cluster; `servers` may name fewer.
    pub server_count: usize,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct NearbyResult {
    pub clusters: Vec<NearbyCluster>,
    /// What went wrong asking a typed address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct NearbyQuery {
    /// Ask this address (`host` or `host:port`) instead of searching the local network.
    #[serde(default)]
    pub address: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct JoinBody {
    /// The chosen cluster's name.
    pub cluster: String,
    /// Its servers' addresses, from the search. The one that issued the key adds this server.
    pub addresses: Vec<String>,
    /// The join key from Add a server on one of them.
    pub key: String,
    /// `all` (Full), `ingest` (Write-only) or `query` (Read-only).
    pub role: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct JoinRequest {
    /// Port of the new server's web API, on the address the request comes from.
    pub http_port: u16,
    /// `all`, `ingest` or `query`.
    pub role: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct Sealed {
    /// 16 bytes, hex: Argon2 salt.
    salt: String,
    /// 12 bytes, hex: AES-GCM nonce.
    nonce: String,
    /// Ciphertext, hex.
    data: String,
}

/// What a cluster sends the server it adds (sealed).
#[derive(Debug, Serialize, Deserialize)]
struct Offer {
    node_id: String,
    role: String,
    settings: BTreeMap<String, Value>,
    /// Set when the new server's own Cassandra joins the storage cluster.
    #[serde(default)]
    storage: Option<crate::storage_join::StorageJoin>,
}

// ------------------------------------------------------------------ cluster side

fn current_key(api: &Api) -> Option<(String, i64)> {
    let g = api.join.issued.lock().unwrap_or_else(|e| e.into_inner());
    g.as_ref().filter(|k| k.until > Instant::now()).map(|k| (k.key.clone(), k.expires_ms))
}

#[utoipa::path(post, path = "/api/v1/cluster/join-key", tag = "cluster",
    responses((status = 200, description = "A new one-time join key; the old one stops working", body = JoinKey),
        (status = 409, description = "This server is not in a cluster yet")))]
pub async fn issue_key(State(api): State<Ctx>) -> Response {
    if api.cluster().is_none() {
        return bad(StatusCode::CONFLICT, "This server is not in a cluster yet: start one here first.");
    }
    let key = new_key();
    let expires_ms = now_ms() + KEY_TTL.as_millis() as i64;
    *api.join.issued.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(Issued { key: key.clone(), until: Instant::now() + KEY_TTL, expires_ms });
    Json(JoinKey { key, expires_ms }).into_response()
}

#[utoipa::path(get, path = "/api/v1/cluster/join-key", tag = "cluster",
    responses((status = 200, description = "The join key in force", body = JoinKey), (status = 404, description = "No key in force")))]
pub async fn get_key(State(api): State<Ctx>) -> Response {
    match current_key(&api) {
        Some((key, expires_ms)) => Json(JoinKey { key, expires_ms }).into_response(),
        None => bad(StatusCode::NOT_FOUND, "No join key in force."),
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().timeout(Duration::from_secs(10)).build().unwrap_or_default()
}

/// `host` or `host:port` to a URL base; port 8080 when none is given.
fn base_url(address: &str) -> String {
    let a = address.trim().trim_start_matches("http://").trim_end_matches('/');
    let has_port =
        a.rsplit_once(':').is_some_and(|(h, p)| !h.ends_with(':') && p.parse::<u16>().is_ok() && !a.starts_with('['))
            || a.contains("]:");
    if has_port { format!("http://{a}") } else { format!("http://{a}:8080") }
}

/// Ask one server whether it waits with `key`; its description when it does.
async fn hello_at(address: &str, key: &str) -> Result<Option<Candidate>, String> {
    let challenge = random::<16>();
    let url = format!("{}/api/v1/cluster/joining/hello", base_url(address));
    let r = client()
        .post(&url)
        .header("content-type", "application/json")
        .body(json!({ "challenge": hex(&challenge) }).to_string())
        .send()
        .await
        .map_err(|e| format!("Could not reach {address}: {}", plain_error(&e)))?;
    if r.status() == reqwest::StatusCode::NOT_FOUND || r.status() == reqwest::StatusCode::CONFLICT {
        return Err(format!(
            "{address} is not waiting to join. On that server, open Cluster and choose Join a cluster."
        ));
    }
    if !r.status().is_success() {
        return Err(format!("{address} answered {}.", r.status()));
    }
    let body = r.bytes().await.map_err(|e| e.to_string())?;
    let h: Hello =
        serde_json::from_slice(&body).map_err(|_| format!("{address} is not a KairoX server waiting to join."))?;
    let mut who = h.who;
    who.address = base_url(address).trim_start_matches("http://").to_string();
    Ok((proof(key, &challenge, &who.name).await? == h.proof).then_some(who))
}

fn plain_error(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "no answer within 10 seconds".into()
    } else if e.is_connect() {
        "connection refused or no route (is the address and port right, and the port open?)".into()
    } else {
        e.to_string()
    }
}

/// This host's IPv4 addresses, loopback and link-local left out.
fn local_ipv4s() -> Vec<Ipv4Addr> {
    let Ok(nets) = sysinfo::Networks::new_with_refreshed_list() else { return vec![] };
    let mut out: Vec<Ipv4Addr> = nets
        .values()
        .flat_map(|n| n.ip_networks().iter().map(|ip| ip.addr))
        .filter_map(|ip| match ip {
            IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_link_local() && !v4.is_unspecified() => Some(v4),
            _ => None,
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Send the search out of the interface with address `iface` and collect
/// the answers for 3 seconds.
async fn search_on<T: serde::de::DeserializeOwned>(iface: Ipv4Addr, msg: String) -> Vec<(SocketAddr, T)> {
    let Ok(sock) = tokio::net::UdpSocket::bind((iface, 0)).await else { return vec![] };
    let _ = sock.set_multicast_ttl_v4(1);
    // Without this the kernel picks one interface for every multicast packet.
    let _ = socket2::SockRef::from(&sock).set_multicast_if_v4(&iface);
    let _ = sock.send_to(msg.as_bytes(), (GROUP, PORT)).await;
    let mut answers: Vec<(SocketAddr, T)> = vec![];
    let until = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut buf = vec![0u8; 8192];
    // Send again halfway, in case the first packet was lost.
    let mut resent = false;
    loop {
        let left = until.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            break;
        }
        match tokio::time::timeout(left.min(Duration::from_millis(1500)), sock.recv_from(&mut buf)).await {
            Ok(Ok((n, from))) => {
                if let Ok(h) = serde_json::from_slice::<T>(&buf[..n])
                    && !answers.iter().any(|(a, _)| *a == from)
                {
                    answers.push((from, h));
                }
            }
            Ok(Err(_)) => break,
            Err(_) if !resent => {
                resent = true;
                let _ = sock.send_to(msg.as_bytes(), (GROUP, PORT)).await;
            }
            Err(_) => {}
        }
    }
    answers
}

/// Send a search out of every interface; all the answers.
async fn search_all<T: serde::de::DeserializeOwned>(msg: String) -> Vec<(SocketAddr, T)> {
    let mut ifaces = local_ipv4s();
    if ifaces.is_empty() {
        ifaces.push(Ipv4Addr::UNSPECIFIED);
    }
    futures::future::join_all(ifaces.into_iter().map(|i| search_on(i, msg.clone())))
        .await
        .into_iter()
        .flatten()
        .collect()
}

/// Multicast search on every interface: every waiting server answers; keep
/// those whose proof matches `key`.
async fn search(key: &str) -> (Vec<Candidate>, usize) {
    let challenge = random::<16>();
    let msg = format!("{FIND_PREFIX}{}", hex(&challenge));
    let mut answers: Vec<(SocketAddr, Hello)> = vec![];
    for (from, h) in search_all::<Hello>(msg).await {
        if !answers.iter().any(|(a, _)| a.ip() == from.ip()) {
            answers.push((from, h));
        }
    }
    let mut found = vec![];
    let mut other = 0;
    for (from, h) in answers {
        let mut who = h.who;
        who.address = SocketAddr::new(from.ip(), h.http_port).to_string();
        if proof(key, &challenge, &who.name).await.is_ok_and(|p| p == h.proof) {
            found.push(who);
        } else {
            other += 1;
        }
    }
    (found, other)
}

#[utoipa::path(post, path = "/api/v1/cluster/find", tag = "cluster", request_body = FindBody,
    responses((status = 200, description = "Servers waiting with the key in force", body = FindResult),
        (status = 409, description = "No join key in force")))]
pub async fn find(State(api): State<Ctx>, Json(b): Json<FindBody>) -> Response {
    let Some((key, _)) = current_key(&api) else {
        return bad(StatusCode::CONFLICT, "Get a join key first: it is valid for 15 minutes.");
    };
    match b.address.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
        Some(addr) => match hello_at(addr, &key).await {
            Ok(Some(c)) => Json(FindResult { servers: vec![c], other_key: 0, problem: None }).into_response(),
            Ok(None) => Json(FindResult {
                servers: vec![],
                other_key: 1,
                problem: Some(format!("{addr} is waiting with another key. Type the key shown here on that server.")),
            })
            .into_response(),
            Err(m) => Json(FindResult { servers: vec![], other_key: 0, problem: Some(m) }).into_response(),
        },
        None => {
            let (servers, other_key) = search(&key).await;
            Json(FindResult { servers, other_key, problem: None }).into_response()
        }
    }
}

/// Settings a new member needs from this one.
fn cluster_settings(api: &Api, role: &str, node_id: &str, has_tls: bool) -> Result<BTreeMap<String, Value>, String> {
    let c = api.cluster().ok_or("This server is not in a cluster.")?;
    if !api.setting_str("cluster.tls.ca_file").is_empty() && !has_tls {
        return Err(
            "This cluster uses mutual TLS: copy the certificates to the new server and set [cluster.tls] there first."
                .into(),
        );
    }
    let mut seeds: Vec<Value> = c
        .members()
        .into_iter()
        .filter(|m| m.alive && !m.leaving && !m.rpc.is_empty())
        .map(|m| Value::String(m.rpc))
        .collect();
    seeds.truncate(5);
    let mut s = BTreeMap::new();
    let mut put = |k: &str, v: Value| {
        s.insert(k.to_string(), v);
    };
    put("cluster.enabled", Value::Bool(true));
    put("cluster.node_id", Value::String(node_id.into()));
    put("cluster.cluster_id", api.setting("cluster.cluster_id"));
    put("cluster.secret", api.setting("cluster.secret"));
    put("cluster.discovery.method", Value::String("seeds".into()));
    put("cluster.discovery.seeds", Value::Array(seeds));
    put("node.role", Value::String(role.into()));
    // The same storage, so every server reads the same data and logins.
    for k in [
        "storage.backend",
        "storage.cassandra.contact_points",
        "storage.cassandra.username",
        "storage.cassandra.password",
        "storage.cassandra.keyspace",
        "storage.cassandra.security_keyspace",
        "storage.cassandra.write_datacenter",
        "storage.cassandra.read_datacenter",
        "storage.cassandra.replication",
    ] {
        let v = api.setting(k);
        if !v.is_null() {
            put(k, v);
        }
    }
    Ok(s)
}

#[utoipa::path(post, path = "/api/v1/cluster/add", tag = "cluster", request_body = AddBody,
    responses((status = 200, description = "The server has the cluster's settings and restarts into the cluster", body = AddResult),
        (status = 409, description = "No key in force, or the server no longer waits with it"),
        (status = 502, description = "The server could not be reached or refused")))]
pub async fn add(State(api): State<Ctx>, Json(b): Json<AddBody>) -> Response {
    if !joinable_role(&b.role) {
        return bad(StatusCode::BAD_REQUEST, "role must be all, ingest or query");
    }
    let Ok(_one) = api.join.adding.try_lock() else {
        return bad(StatusCode::CONFLICT, BUSY);
    };
    let Some((key, _)) = current_key(&api) else {
        return bad(
            StatusCode::CONFLICT,
            "The join key has expired. Get a new key and type it on the new server again.",
        );
    };
    // Ask again with a fresh challenge: the server must still wait with this key.
    let who = match hello_at(&b.address, &key).await {
        Ok(Some(w)) => w,
        Ok(None) => return bad(StatusCode::CONFLICT, "That server now waits with another key."),
        Err(m) => return bad(StatusCode::BAD_GATEWAY, m),
    };
    match add_candidate(&api, &key, who, &b.role).await {
        Ok(r) => r,
        Err((status, m)) => bad(status, m),
    }
}

const BUSY: &str = "Another server is being added now. Wait until it is in the cluster, then get a new key.";

fn joinable_role(role: &str) -> bool {
    matches!(role, "all" | "ingest" | "query")
}

/// Send `who`, which has just proved it waits with `key`, this cluster's
/// settings, and use the key up. The caller holds [`JoinState::adding`].
async fn add_candidate(api: &Api, key: &str, who: Candidate, role: &str) -> Result<Response, (StatusCode, String)> {
    // A down member's name is free again: a server that rejoins keeps its name.
    let taken: Vec<String> =
        api.cluster().map(|c| c.members().into_iter().filter(|m| m.alive).map(|m| m.id).collect()).unwrap_or_default();
    let mut node_id = who.name.clone();
    let mut n = 2;
    while taken.contains(&node_id) {
        node_id = format!("{}-{n}", who.name);
        n += 1;
    }
    let settings = match cluster_settings(api, role, &node_id, who.cluster_tls) {
        Ok(s) => s,
        Err(m) => return Err((StatusCode::CONFLICT, m)),
    };
    let storage = match crate::storage_join::prepare(api, &who.address, who.storage_helper).await {
        Ok(s) => s,
        Err(m) => return Err((StatusCode::CONFLICT, m)),
    };
    let joins_storage = storage.is_some();
    let offer = Offer { node_id: node_id.clone(), role: role.to_string(), settings, storage };
    let plain = serde_json::to_vec(&offer).unwrap_or_default();
    let salt = random::<16>();
    let nonce = random::<12>();
    let k = match derive(key, &salt, "kairox-join-accept").await {
        Ok(k) => k,
        Err(m) => return Err((StatusCode::INTERNAL_SERVER_ERROR, m)),
    };
    let Ok(data) = Aes256Gcm::new(&k.into()).encrypt(&Nonce::from(nonce), plain.as_slice()) else {
        return Err((StatusCode::INTERNAL_SERVER_ERROR, "encryption failed".into()));
    };
    let sealed = Sealed { salt: hex(&salt), nonce: hex(&nonce), data: hex(&data) };
    let url = format!("{}/api/v1/cluster/joining/accept", base_url(&who.address));
    let r = client()
        .post(&url)
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&sealed).unwrap_or_default())
        .send()
        .await;
    match r {
        Ok(r) if r.status().is_success() => {
            // Used up: the next server needs a new key.
            *api.join.issued.lock().unwrap_or_else(|e| e.into_inner()) = None;
            tracing::info!(node_id = %node_id, address = %who.address, role = %role, "cluster: server added");
            Ok(crate::auth::noted(
                Json(AddResult { node_id: node_id.clone(), storage_joins: joins_storage }).into_response(),
                Some(node_id),
                format!("address {}, role {role}", who.address),
            ))
        }
        Ok(r) => {
            let status = r.status();
            let text = r.text().await.unwrap_or_default();
            let msg = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v["errors"][0].as_str().map(str::to_string))
                .unwrap_or_else(|| format!("answered {status}"));
            Err((StatusCode::BAD_GATEWAY, format!("{} refused: {msg}", who.address)))
        }
        Err(e) => Err((StatusCode::BAD_GATEWAY, format!("Could not reach {}: {}", who.address, plain_error(&e)))),
    }
}

// ------------------------------------------------------------------ choosing a cluster

/// Tells clusters of one name apart. Members answer it to anyone, so it is
/// only 16 bits of a slow hash of the cluster secret: far too little to
/// check a guessed secret against, enough for the few clusters of a network.
async fn cluster_mark(secret: &str, name: &str) -> Result<String, String> {
    let (secret, salt) = (secret.to_string(), format!("kairox-cluster-mark {name}"));
    tokio::task::spawn_blocking(move || {
        let mut out = [0u8; 32];
        argon2::Argon2::default()
            .hash_password_into(secret.as_bytes(), salt.as_bytes(), &mut out)
            .map_err(|e| format!("key derivation: {e}"))?;
        Ok(hex(&out[..2]))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The web API uses HTTPS.
pub(crate) fn serves_https(api: &Api) -> bool {
    api.setting("http.self_signed_tls") == Value::Bool(true) || !api.setting_str("http.tls.cert_file").is_empty()
}

/// This member's answer to a search for clusters; none outside a cluster.
async fn about_here(api: &Api) -> Option<ClusterAbout> {
    let c = api.cluster()?;
    let name = c.config().cluster_id.clone();
    let secret = c.config().secret.clone().unwrap_or_default();
    let id = api.join.cluster_mark.get_or_try_init(|| cluster_mark(&secret, &name)).await.ok()?.clone();
    let up: Vec<_> = c.members().into_iter().filter(|m| m.alive && !m.leaving).collect();
    Some(ClusterAbout {
        cluster: name,
        id,
        server: c.id().to_string(),
        http_port: port_of(&api.setting_str("http.listen"), 8080),
        https: serves_https(api),
        version: env!("CARGO_PKG_VERSION").into(),
        server_count: up.len(),
        servers: up.into_iter().take(MAX_SERVERS).map(|m| NearbyServer { name: m.id, address: m.http }).collect(),
    })
}

#[utoipa::path(get, path = "/api/v1/cluster/about", tag = "cluster",
    responses((status = 200, description = "The cluster's name and servers, for a server choosing one to join", body = ClusterAbout),
        (status = 404, description = "This server is not in a cluster")))]
pub async fn about(State(api): State<Ctx>) -> Response {
    match about_here(&api).await {
        Some(a) => Json(a).into_response(),
        None => bad(StatusCode::NOT_FOUND, "This server is not in a cluster."),
    }
}

/// One entry per cluster from the members' answers. A member that answered
/// is listed at the address it answered from, before those only heard of.
fn group_clusters(answers: Vec<(String, ClusterAbout)>) -> Vec<NearbyCluster> {
    let mut out: Vec<NearbyCluster> = vec![];
    let mut heard: Vec<(usize, Vec<NearbyServer>)> = vec![];
    for (address, a) in answers {
        let i = out.iter().position(|c| c.name == a.cluster && c.id == a.id).unwrap_or_else(|| {
            out.push(NearbyCluster {
                name: a.cluster.clone(),
                id: a.id.clone(),
                version: a.version.clone(),
                https: a.https,
                servers: vec![],
                server_count: 0,
            });
            out.len() - 1
        });
        let c = &mut out[i];
        c.server_count = c.server_count.max(a.server_count);
        if !c.servers.iter().any(|s| s.name == a.server) {
            c.servers.push(NearbyServer { name: a.server, address });
        }
        heard.push((i, a.servers));
    }
    for (i, servers) in heard {
        for s in servers {
            if !s.address.is_empty() && !out[i].servers.iter().any(|x| x.name == s.name) {
                out[i].servers.push(s);
            }
        }
    }
    for c in &mut out {
        c.server_count = c.server_count.max(c.servers.len());
    }
    out.sort_by(|a, b| (&a.name, &a.servers[0].name, &a.id).cmp(&(&b.name, &b.servers[0].name, &b.id)));
    out
}

async fn about_at(address: &str) -> Result<ClusterAbout, String> {
    let r = client()
        .get(format!("{}/api/v1/cluster/about", base_url(address)))
        .send()
        .await
        .map_err(|e| format!("Could not reach {address}: {}", plain_error(&e)))?;
    match r.status().as_u16() {
        200 => {}
        404 => return Err(format!("{address} is not in a cluster.")),
        401 => {
            return Err(format!(
                "{address} runs an older KairoX that cannot be asked from here. Upgrade it, or wait to be added from there."
            ));
        }
        s => return Err(format!("{address} answered {s}.")),
    }
    let body = r.bytes().await.map_err(|e| e.to_string())?;
    serde_json::from_slice(&body).map_err(|_| format!("{address} is not a KairoX server."))
}

#[utoipa::path(get, path = "/api/v1/cluster/nearby", tag = "cluster", params(NearbyQuery),
    responses((status = 200, description = "Clusters this server could join", body = NearbyResult)))]
pub async fn nearby(axum::extract::Query(q): axum::extract::Query<NearbyQuery>) -> Json<NearbyResult> {
    if let Some(addr) = q.address.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
        return Json(match about_at(addr).await {
            Ok(a) => {
                let at = base_url(addr).trim_start_matches("http://").to_string();
                NearbyResult { clusters: group_clusters(vec![(at, a)]), problem: None }
            }
            Err(m) => NearbyResult { clusters: vec![], problem: Some(m) },
        });
    }
    let msg = format!("{CLUSTERS_PREFIX:<CLUSTERS_LEN$}");
    let answers = search_all::<ClusterAbout>(msg).await;
    let answers = answers.into_iter().map(|(from, a)| (SocketAddr::new(from.ip(), a.http_port).to_string(), a));
    Json(NearbyResult { clusters: group_clusters(answers.collect()), problem: None })
}

/// Answer searches: a cluster member's for clusters, and every server's for
/// servers that take connectors ([`crate::connect`]).
pub fn spawn_announcer(api: &Ctx) {
    let weak = Arc::downgrade(api);
    tokio::spawn(async move {
        let sock = match search_socket() {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(
                    "cannot listen on UDP {PORT}: {e}; new servers and connectors must type this server's address"
                );
                return;
            }
        };
        let mut buf = vec![0u8; 2 * CLUSTERS_LEN];
        loop {
            // Again every minute: a network may come up after this server.
            for iface in local_ipv4s() {
                let _ = sock.join_multicast_v4(GROUP, iface);
            }
            let until = tokio::time::Instant::now() + Duration::from_secs(60);
            while let Ok(got) = tokio::time::timeout_at(until, sock.recv_from(&mut buf)).await {
                let Ok((n, from)) = got else {
                    // Windows reports an unreachable earlier answer here.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                if n < CLUSTERS_LEN {
                    continue;
                }
                let Some(api) = weak.upgrade() else { return };
                let answer = if buf[..n].starts_with(CLUSTERS_PREFIX.as_bytes()) {
                    about_here(&api).await.and_then(|a| serde_json::to_vec(&a).ok())
                } else if buf[..n].starts_with(crate::connect::SEARCH.as_bytes()) {
                    crate::connect::about_here(&api).and_then(|a| serde_json::to_vec(&a).ok())
                } else {
                    None
                };
                if let Some(b) = answer {
                    let _ = sock.send_to(&b, from).await;
                }
            }
            if weak.strong_count() == 0 {
                return;
            }
        }
    });
}

#[utoipa::path(post, path = "/api/v1/cluster/join-request", tag = "cluster", request_body = JoinRequest,
    responses((status = 200, description = "The caller waited with the key in force and has the cluster's settings", body = AddResult),
        (status = 403, description = "The caller waits with another key"),
        (status = 409, description = "Another server is being added, or this one cannot be"),
        (status = 410, description = "No join key in force here"),
        (status = 429, description = "Too many wrong keys from this address"),
        (status = 502, description = "The caller could not be reached back")))]
pub async fn join_request(State(api): State<Ctx>, req: axum::extract::Request) -> Response {
    let Some(ip) = req.extensions().get::<axum::extract::ConnectInfo<SocketAddr>>().map(|c| c.0.ip().to_canonical())
    else {
        return bad(StatusCode::BAD_REQUEST, "the caller's address is unknown");
    };
    let body = axum::body::to_bytes(req.into_body(), 4096).await.unwrap_or_default();
    let Some(b) = serde_json::from_slice::<JoinRequest>(&body).ok().filter(|b| joinable_role(&b.role)) else {
        return bad(StatusCode::BAD_REQUEST, "not a join request");
    };
    if blocked(&api, ip) {
        return bad(StatusCode::TOO_MANY_REQUESTS, "Too many wrong keys from this server; try again in 10 minutes.");
    }
    let Ok(_one) = api.join.adding.try_lock() else {
        return bad(StatusCode::CONFLICT, BUSY);
    };
    let Some((key, _)) = current_key(&api) else {
        return bad(StatusCode::GONE, "No join key in force on this server.");
    };
    // Nothing in the request is trusted: the caller is asked back, and must
    // prove with a fresh challenge that it holds the key.
    let who = match hello_at(&SocketAddr::new(ip, b.http_port).to_string(), &key).await {
        Ok(Some(w)) => w,
        Ok(None) => {
            wrong_try(&api, ip);
            tracing::warn!(from = %ip, "cluster join: request with another key");
            return bad(StatusCode::FORBIDDEN, "That is not the join key in force.");
        }
        Err(m) => return bad(StatusCode::BAD_GATEWAY, m),
    };
    match add_candidate(&api, &key, who, &b.role).await {
        Ok(r) => r,
        Err((status, m)) => bad(status, m),
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct StartResult {
    pub node_id: String,
    /// Address other servers use to reach this one.
    pub rpc: String,
}

/// The cluster address "Start a cluster" would give this server, and why.
#[derive(Debug, Serialize, ToSchema, PartialEq, Eq)]
pub struct StartAddress {
    /// `ip:port` other servers dial.
    pub rpc: String,
    /// Where it came from: `configured` (the "Cluster address for others"
    /// setting), `listen` (the cluster port is bound to one address),
    /// `seeds` (this host's address towards the configured seeds),
    /// `browser` (the address this page was opened on) or `route` (this
    /// host's address on its default route).
    pub source: String,
    /// The "Cluster name" setting.
    pub name: String,
}

/// Optional body of `POST /api/v1/cluster/start`.
#[derive(Debug, Default, Deserialize, ToSchema)]
pub struct StartBody {
    /// The cluster address other servers should use, `ip` or `ip:port`.
    /// Empty: the one `GET /api/v1/cluster/start` suggests.
    #[serde(default)]
    pub rpc: Option<String>,
    /// The cluster's name, shown to servers looking for one to join.
    /// Empty: the "Cluster name" setting.
    #[serde(default)]
    pub name: Option<String>,
}

/// Pick the address the others reach this server on. In order: the
/// configured advertise address; the cluster listen address when it is a
/// specific one; this host's address towards the first seed; the address
/// the web UI was opened on; this host's address on its default route.
/// Loopback and unspecified addresses are never picked from the automatic
/// sources. `towards` gives this host's address on the route to an IP.
pub(crate) fn choose_rpc_address(
    configured: &str,
    listen: &str,
    seeds: &[String],
    reached_on: Option<IpAddr>,
    towards: impl Fn(IpAddr) -> Option<IpAddr>,
) -> StartAddress {
    let port = port_of(listen, 8091);
    let pick = |ip: IpAddr, source: &str| StartAddress {
        rpc: SocketAddr::new(ip, port).to_string(),
        source: source.into(),
        name: String::new(),
    };
    let usable = |ip: &IpAddr| !ip.is_loopback() && !ip.is_unspecified() && !ip.is_multicast();
    let configured = configured.trim();
    if !configured.is_empty() {
        let rpc = match configured.parse::<IpAddr>() {
            Ok(ip) => SocketAddr::new(ip, port).to_string(),
            Err(_) if configured.contains(':') => configured.to_string(),
            Err(_) => format!("{configured}:{port}"),
        };
        return StartAddress { rpc, source: "configured".into(), name: String::new() };
    }
    if let Ok(a) = listen.parse::<SocketAddr>()
        && usable(&a.ip())
    {
        return pick(a.ip(), "listen");
    }
    for seed in seeds {
        let ip = seed.parse::<SocketAddr>().map(|a| a.ip()).or_else(|_| seed.parse::<IpAddr>()).ok().or_else(|| {
            use std::net::ToSocketAddrs;
            seed.to_socket_addrs().ok().and_then(|mut a| a.next()).map(|a| a.ip())
        });
        if let Some(ip) = ip.and_then(&towards).filter(usable) {
            return pick(ip, "seeds");
        }
    }
    if let Some(ip) = reached_on.filter(usable) {
        return pick(ip, "browser");
    }
    let probe = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));
    let ip = towards(probe).filter(usable).unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
    pick(ip, "route")
}

/// The IP in a `Host` header, when it is one (`10.0.0.5:8080`, `[fe80::1]`).
fn host_ip(headers: &axum::http::HeaderMap) -> Option<IpAddr> {
    let h = headers.get(axum::http::header::HOST)?.to_str().ok()?.trim();
    if let Ok(a) = h.parse::<SocketAddr>() {
        return Some(a.ip());
    }
    h.trim_start_matches('[').trim_end_matches(']').parse().ok()
}

fn start_address(api: &Api, headers: &axum::http::HeaderMap) -> StartAddress {
    let seeds: Vec<String> = match api.setting("cluster.discovery.seeds") {
        Value::Array(a) => a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
        Value::String(s) => s.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
        _ => vec![],
    };
    let a = choose_rpc_address(
        &api.setting_str("cluster.rpc_advertise"),
        &api.setting_str("cluster.rpc_listen"),
        &seeds,
        host_ip(headers),
        local_ip_towards,
    );
    StartAddress { name: api.setting_str("cluster.cluster_id"), ..a }
}

#[utoipa::path(get, path = "/api/v1/cluster/start", tag = "cluster",
    responses((status = 200, description = "The cluster address Start a cluster would use; the admin may change it", body = StartAddress)))]
pub async fn start_address_get(State(api): State<Ctx>, headers: axum::http::HeaderMap) -> Response {
    Json(start_address(&api, &headers)).into_response()
}

#[utoipa::path(post, path = "/api/v1/cluster/start", tag = "cluster", request_body = StartBody,
    responses((status = 200, description = "Cluster turned on; the server restarts as its first member", body = StartResult),
        (status = 400, description = "The address given is not an IP address"),
        (status = 409, description = "Already in a cluster, or not on Cassandra storage")))]
pub async fn start(State(api): State<Ctx>, headers: axum::http::HeaderMap, body: axum::body::Bytes) -> Response {
    if api.cluster().is_some() {
        return bad(StatusCode::CONFLICT, "This server is already in a cluster.");
    }
    if api.setting_str("storage.backend") != "cassandra" {
        return bad(
            StatusCode::CONFLICT,
            "A cluster keeps its data in Cassandra. Set Settings → Storage → Database to Cassandra first.",
        );
    }
    let Some(settings) = api.settings.get().cloned() else {
        return bad(StatusCode::CONFLICT, "This server's settings cannot be changed from the web UI.");
    };
    let b: StartBody = if body.iter().all(u8::is_ascii_whitespace) {
        StartBody::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(b) => b,
            Err(e) => return bad(StatusCode::BAD_REQUEST, format!("Invalid body: {e}")),
        }
    };
    let rpc_port = port_of(&api.setting_str("cluster.rpc_listen"), 8091);
    let rpc = match b.rpc.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => start_address(&api, &headers).rpc,
        Some(given) => match (given.parse::<SocketAddr>(), given.parse::<IpAddr>()) {
            (Ok(a), _) => a.to_string(),
            (_, Ok(ip)) => SocketAddr::new(ip, rpc_port).to_string(),
            _ => {
                return bad(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "{given} is not an IP address: type this server's address as the others reach it, such as 10.0.0.5"
                    ),
                );
            }
        },
    };
    let node_id = host_name(&api);
    let mut secret = api.setting_str("cluster.secret");
    if secret.len() < 16 {
        secret = hex(&random::<24>());
    }
    let mut v = BTreeMap::new();
    if let Some(name) = b.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        if name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
            return bad(StatusCode::BAD_REQUEST, format!("A cluster name has at most {MAX_NAME} characters."));
        }
        if name != api.setting_str("cluster.cluster_id") {
            v.insert("cluster.cluster_id".into(), Value::String(name.into()));
        }
    }
    v.insert("cluster.enabled".into(), Value::Bool(true));
    v.insert("cluster.node_id".into(), Value::String(node_id.clone()));
    v.insert("cluster.secret".into(), Value::String(secret));
    v.insert("cluster.discovery.method".into(), Value::String("seeds".into()));
    v.insert("cluster.discovery.seeds".into(), json!([rpc]));
    // Advertise exactly that address after the restart, not one found again.
    v.insert("cluster.rpc_advertise".into(), Value::String(rpc.clone()));
    if let Err(r) = settings.update(v) {
        return (StatusCode::BAD_REQUEST, Json(r)).into_response();
    }
    tracing::info!(node_id = %node_id, rpc = %rpc, "cluster: started here; restarting");
    restart_soon(&api, true);
    Json(StartResult { node_id, rpc }).into_response()
}

/// Restart in a moment. `same_logins`: the accounts are the same afterwards,
/// so people stay signed in. Never when this server joins or leaves a
/// cluster: `admin` is then another account with another password.
fn restart_soon(api: &Ctx, same_logins: bool) {
    let a = api.clone();
    a.keep_sessions.store(same_logins, std::sync::atomic::Ordering::SeqCst);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(800)).await;
        a.request_restart();
    });
}

// ------------------------------------------------------------------ remove a server, change its role

const ROLES: [&str; 4] = ["all", "ingest", "query", "coordinator"];

/// Run an administrator's command sent by another member (see
/// [`kairox_cluster::Cluster::set_command_handler`]).
pub fn run_command(api: &Arc<Api>, kind: &str, role: &str) -> Result<String, String> {
    if kind == crate::type_locks::COMMAND {
        return crate::type_locks::command(api, role);
    }
    let settings = api.settings.get().cloned().ok_or("this server's settings cannot be changed remotely")?;
    let mut v = BTreeMap::new();
    let msg = match kind {
        "leave" => {
            v.insert("cluster.enabled".to_string(), Value::Bool(false));
            "leaving the cluster; restarting to work alone"
        }
        "role" if ROLES.contains(&role) => {
            v.insert("node.role".to_string(), Value::String(role.into()));
            "taking the new role; restarting"
        }
        "role" => return Err(format!("unknown role {role}")),
        "storage-job" if ["repair", "cleanup"].contains(&role) => {
            let job = role.to_string();
            tokio::spawn(async move {
                if let Err(e) = crate::storage_join::job_here(&job, vec![]).await {
                    tracing::error!("storage {job}: {e}");
                }
            });
            return Ok(format!("{role} started"));
        }
        _ => return Err(format!("unknown command {kind}")),
    };
    settings.update(v).map_err(|r| r.errors.join("; "))?;
    tracing::info!(kind, role, "cluster: {msg}");
    restart_soon(api, kind == "role");
    Ok(msg.into())
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct RoleBody {
    /// `all` (Full), `ingest` (Write-only), `query` (Read-only) or `coordinator`.
    pub role: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MemberChange {
    /// What happened, in plain words.
    pub message: String,
}

fn member_change(msg: impl Into<String>) -> Response {
    Json(MemberChange { message: msg.into() }).into_response()
}

#[utoipa::path(post, path = "/api/v1/cluster/members/{id}/remove", tag = "cluster",
    params(("id" = String, Path, description = "Server name")),
    responses((status = 200, description = "Removed", body = MemberChange),
        (status = 409, description = "This server, the last one, or not in a cluster"),
        (status = 502, description = "The server could not be told to leave")))]
pub async fn remove_member(State(api): State<Ctx>, axum::extract::Path(id): axum::extract::Path<String>) -> Response {
    let Some(c) = api.cluster().cloned() else {
        return bad(StatusCode::CONFLICT, "This server is not in a cluster.");
    };
    let members = c.members();
    let Some(m) = members.iter().find(|m| m.id == id) else {
        return bad(StatusCode::NOT_FOUND, format!("No server {id} in this cluster."));
    };
    if m.id == members[0].id {
        return bad(StatusCode::CONFLICT, "Remove this server from another server of the cluster.");
    }
    if m.alive {
        if members.iter().filter(|m| m.alive).count() < 2 {
            return bad(StatusCode::CONFLICT, "The cluster needs at least one server.");
        }
        // It drains its write-ahead log to storage while it shuts down.
        if let Err(e) = c.command(&id, "leave", "").await {
            return bad(StatusCode::BAD_GATEWAY, format!("Could not tell {id} to leave: {e}"));
        }
    }
    let told = c.forget_everywhere(&id).await;
    let msg = if m.alive {
        format!("{id} left the cluster and now works alone; {told} servers dropped it from their lists.")
    } else {
        format!(
            "{id} was down and is removed; {told} servers dropped it from their lists. If it is started again, it comes back by itself."
        )
    };
    crate::auth::noted(member_change(msg), Some(id), if m.alive { "left" } else { "forgotten while down" })
}

#[utoipa::path(post, path = "/api/v1/cluster/members/{id}/role", tag = "cluster", request_body = RoleBody,
    params(("id" = String, Path, description = "Server name")),
    responses((status = 200, description = "The server takes the role and restarts", body = MemberChange),
        (status = 409, description = "Not in a cluster, or the server is down"),
        (status = 502, description = "The server could not be told")))]
pub async fn change_role(
    State(api): State<Ctx>,
    axum::extract::Path(id): axum::extract::Path<String>,
    Json(b): Json<RoleBody>,
) -> Response {
    if !ROLES.contains(&b.role.as_str()) {
        return bad(StatusCode::BAD_REQUEST, "role must be all, ingest, query or coordinator");
    }
    let Some(c) = api.cluster().cloned() else {
        return bad(StatusCode::CONFLICT, "This server is not in a cluster.");
    };
    let members = c.members();
    let Some(m) = members.iter().find(|m| m.id == id) else {
        return bad(StatusCode::NOT_FOUND, format!("No server {id} in this cluster."));
    };
    if !m.alive {
        return bad(StatusCode::CONFLICT, format!("{id} is down; start it first."));
    }
    let owners_after = members
        .iter()
        .filter(|x| x.alive)
        .filter(|x| if x.id == id { b.role != "query" } else { x.role.owns_shards() })
        .count();
    if owners_after == 0 {
        return bad(StatusCode::CONFLICT, "At least one server must take writes (Full or Write-only).");
    }
    let r =
        if m.id == members[0].id { run_command(&api, "role", &b.role) } else { c.command(&id, "role", &b.role).await };
    match r {
        Ok(_) => crate::auth::noted(
            member_change(format!("{id} takes the new role and restarts; it is back in a few seconds.")),
            Some(id),
            format!("role {}", b.role),
        ),
        Err(e) => bad(StatusCode::BAD_GATEWAY, format!("Could not change the role of {id}: {e}")),
    }
}

// ------------------------------------------------------------------ new server side

fn joining_view(api: &Api) -> JoiningView {
    let w = api.join.waiting.lock().unwrap_or_else(|e| e.into_inner()).clone();
    JoiningView {
        in_cluster: api.cluster().is_some(),
        waiting: w.as_ref().is_some_and(|w| w.joined.is_none()),
        since_ms: w.as_ref().map(|w| w.since_ms),
        cluster: w.as_ref().and_then(|w| w.cluster.clone()),
        asking: w.as_ref().is_some_and(|w| w.asking && w.joined.is_none()),
        joined_as: w.and_then(|w| w.joined),
        problem: api.join.problem.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        storage: api.setting_str("storage.backend"),
        name: host_name(api),
    }
}

#[utoipa::path(get, path = "/api/v1/cluster/joining", tag = "cluster",
    responses((status = 200, description = "Whether this server waits to join a cluster", body = JoiningView)))]
pub async fn joining(State(api): State<Ctx>) -> Json<JoiningView> {
    Json(joining_view(&api))
}

#[utoipa::path(post, path = "/api/v1/cluster/joining", tag = "cluster", request_body = WaitBody,
    responses((status = 200, description = "Waiting to be added, with this key", body = JoiningView),
        (status = 400, description = "Not a join key"), (status = 409, description = "Already in a cluster")))]
pub async fn wait(State(api): State<Ctx>, Json(b): Json<WaitBody>) -> Response {
    match wait_with(&api, &b.key, None) {
        Ok(_) => Json(joining_view(&api)).into_response(),
        Err(r) => *r,
    }
}

/// Start waiting with `key`, for `cluster` or for any; which wait this is.
fn wait_with(api: &Ctx, key: &str, cluster: Option<String>) -> Result<[u8; 8], Box<Response>> {
    if api.cluster().is_some() {
        return Err(Box::new(bad(StatusCode::CONFLICT, "This server is already in a cluster.")));
    }
    let key = normalize(key);
    if key.len() != KEY_LEN || !key.bytes().all(|c| ALPHABET.contains(&c)) {
        return Err(Box::new(bad(
            StatusCode::BAD_REQUEST,
            "A join key has 8 letters and digits, like ABCD-EFGH. It never has 0, O, 1 or I.",
        )));
    }
    let w = Waiting::new(key, cluster);
    let attempt = w.attempt;
    {
        let mut g = api.join.waiting.lock().unwrap_or_else(|e| e.into_inner());
        if g.as_ref().is_some_and(|w| w.joined.is_some()) {
            return Err(Box::new(bad(StatusCode::CONFLICT, "This server is already joining a cluster.")));
        }
        *g = Some(w);
    }
    *api.join.problem.lock().unwrap_or_else(|e| e.into_inner()) = None;
    start_responder(api);
    Ok(attempt)
}

#[utoipa::path(post, path = "/api/v1/cluster/join", tag = "cluster", request_body = JoinBody,
    responses((status = 200, description = "Asking the cluster; follow it with GET /api/v1/cluster/joining", body = JoiningView),
        (status = 400, description = "Not a join key, no address or no such role"),
        (status = 409, description = "Already in a cluster")))]
pub async fn join(State(api): State<Ctx>, Json(b): Json<JoinBody>) -> Response {
    if !joinable_role(&b.role) {
        return bad(StatusCode::BAD_REQUEST, "role must be all, ingest or query");
    }
    if b.addresses.is_empty() || b.addresses.len() > 64 {
        return bad(StatusCode::BAD_REQUEST, "Choose a cluster first.");
    }
    let attempt = match wait_with(&api, &b.key, Some(b.cluster.clone())) {
        Ok(a) => a,
        Err(r) => return *r,
    };
    let a = api.clone();
    tokio::spawn(async move {
        let asked = ask_to_join(&a, &b.cluster, &b.addresses, &b.role).await;
        let mut waiting = a.join.waiting.lock().unwrap_or_else(|e| e.into_inner());
        // Stopped, started again or joined meanwhile: that stands.
        let Some(w) = waiting.as_mut().filter(|w| w.attempt == attempt && w.joined.is_none()) else { return };
        let (keep, problem) = match asked {
            Asked::Added => return,
            Asked::Refused(m) => (false, m),
            Asked::Unreachable(m) => (true, m),
        };
        tracing::warn!(cluster = %b.cluster, "cluster join: {problem}");
        w.asking = false;
        if !keep {
            *waiting = None;
        }
        drop(waiting);
        *a.join.problem.lock().unwrap_or_else(|e| e.into_inner()) = Some(problem);
        if !keep && let Some(h) = a.join.responder.lock().unwrap_or_else(|e| e.into_inner()).take() {
            h.abort();
        }
    });
    Json(joining_view(&api)).into_response()
}

/// How asking a cluster to add this server went.
#[derive(Debug, PartialEq, Eq)]
enum Asked {
    Added,
    /// It answered no: back to the start, saying why.
    Refused(String),
    /// No server could be asked: keep waiting, to be added from there.
    Unreachable(String),
}

/// Ask the cluster's servers in turn: only the one that issued the key can
/// add this server.
async fn ask_to_join(api: &Api, cluster: &str, addresses: &[String], role: &str) -> Asked {
    // Preparing the storage on the cluster's side can take minutes.
    let client = match reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(360))
        .build()
    {
        Ok(c) => c,
        Err(e) => return Asked::Refused(format!("This server cannot make web requests: {e}")),
    };
    let body = json!({ "http_port": port_of(&api.setting_str("http.listen"), 8080), "role": role }).to_string();
    let (mut wrong_key, mut no_key, mut refused) = (false, false, None);
    for address in addresses {
        let r = client
            .post(format!("{}/api/v1/cluster/join-request", base_url(address)))
            .header("content-type", "application/json")
            .body(body.clone())
            .send()
            .await;
        let r = match r {
            Ok(r) => r,
            Err(e) => {
                tracing::info!("cluster join: could not ask {address}: {}", plain_error(&e));
                continue;
            }
        };
        match r.status().as_u16() {
            200 => return Asked::Added,
            403 => wrong_key = true,
            410 => no_key = true,
            409 | 429 | 502 => {
                let v: Value = r.bytes().await.ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
                let m = v["errors"][0].as_str().unwrap_or("it gave no reason").to_string();
                refused.get_or_insert(format!("{address} could not add this server: {m}"));
            }
            s => tracing::info!("cluster join: {address} answered {s}"),
        }
    }
    if let Some(m) = refused {
        Asked::Refused(m)
    } else if wrong_key {
        Asked::Refused(format!(
            "That is not the join key of {cluster}. Compare it with the key under Cluster → Add a server there."
        ))
    } else if no_key {
        Asked::Refused(format!(
            "{cluster} has no join key in force: it was used, has expired, or was never made. Open Cluster → Add a server on one of its servers to get one."
        ))
    } else {
        Asked::Unreachable(format!(
            "This server could not ask {cluster} directly. Finish on the server that shows the key: under Find, choose this server."
        ))
    }
}

#[utoipa::path(delete, path = "/api/v1/cluster/joining", tag = "cluster",
    responses((status = 200, description = "No longer waiting", body = JoiningView)))]
pub async fn stop_waiting(State(api): State<Ctx>) -> Json<JoiningView> {
    *api.join.waiting.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *api.join.problem.lock().unwrap_or_else(|e| e.into_inner()) = None;
    if let Some(h) = api.join.responder.lock().unwrap_or_else(|e| e.into_inner()).take() {
        h.abort();
    }
    Json(joining_view(&api))
}

fn waiting_key(api: &Api) -> Option<String> {
    let g = api.join.waiting.lock().unwrap_or_else(|e| e.into_inner());
    g.as_ref().filter(|w| w.joined.is_none()).map(|w| w.key.clone())
}

async fn hello_for(api: &Api, key: &str, challenge: &[u8]) -> Result<Hello, String> {
    let host = api.stats.host_now();
    let name = host_name(api);
    let since = api.join.waiting.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(0, |w| w.since_ms);
    let proof = proof(key, challenge, &name).await?;
    Ok(Hello {
        who: Candidate {
            name,
            address: String::new(),
            version: env!("CARGO_PKG_VERSION").into(),
            cpus: host.cpus,
            memory_total: host.memory_total,
            disk_total: host.disk_total,
            disk_used: host.disk_used,
            waiting_since_ms: since,
            storage: api.setting_str("storage.backend"),
            cluster_tls: ["cluster.tls.ca_file", "cluster.tls.cert_file", "cluster.tls.key_file"]
                .iter()
                .all(|k| !api.setting_str(k).is_empty()),
            storage_helper: crate::storage_join::helper().is_some(),
        },
        http_port: port_of(&api.setting_str("http.listen"), 8080),
        proof,
    })
}

#[utoipa::path(post, path = "/api/v1/cluster/joining/hello", tag = "cluster", request_body = HelloBody,
    responses((status = 200, description = "This server waits to join; with proof it holds the key"),
        (status = 404, description = "Not waiting to join")))]
pub async fn hello(State(api): State<Ctx>, Json(b): Json<HelloBody>) -> Response {
    let Some(key) = waiting_key(&api) else {
        return bad(StatusCode::NOT_FOUND, "This server is not waiting to join a cluster.");
    };
    let Some(challenge) = unhex(&b.challenge).filter(|c| c.len() == 16) else {
        return bad(StatusCode::BAD_REQUEST, "challenge must be 16 bytes in hex");
    };
    match hello_for(&api, &key, &challenge).await {
        Ok(h) => Json(h).into_response(),
        Err(m) => bad(StatusCode::INTERNAL_SERVER_ERROR, m),
    }
}

/// True when `ip` has used up its wrong tries.
fn blocked(api: &Api, ip: IpAddr) -> bool {
    let t = api.join.tries.lock().unwrap_or_else(|e| e.into_inner());
    t.get(&ip).is_some_and(|(n, at)| *n >= MAX_TRIES && at.elapsed() < BLOCK)
}

fn wrong_try(api: &Api, ip: IpAddr) {
    let mut t = api.join.tries.lock().unwrap_or_else(|e| e.into_inner());
    let e = t.entry(ip).or_insert((0, Instant::now()));
    if e.1.elapsed() >= BLOCK {
        *e = (0, Instant::now());
    }
    e.0 += 1;
    e.1 = Instant::now();
}

#[utoipa::path(post, path = "/api/v1/cluster/joining/accept", tag = "cluster",
    responses((status = 200, description = "Settings taken; this server restarts into the cluster"),
        (status = 403, description = "Sealed with another key"), (status = 404, description = "Not waiting to join"),
        (status = 429, description = "Too many wrong keys from this address")))]
pub async fn accept(State(api): State<Ctx>, req: axum::extract::Request) -> Response {
    let ip = req
        .extensions()
        .get::<axum::extract::ConnectInfo<SocketAddr>>()
        .map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |c| c.0.ip());
    let Ok(body) = axum::body::to_bytes(req.into_body(), 64 * 1024).await else {
        return bad(StatusCode::BAD_REQUEST, "not a join offer");
    };
    if blocked(&api, ip) {
        return bad(StatusCode::TOO_MANY_REQUESTS, "Too many wrong keys from this address; try again in 10 minutes.");
    }
    let Some(key) = waiting_key(&api) else {
        return bad(StatusCode::NOT_FOUND, "This server is not waiting to join a cluster.");
    };
    let Ok(sealed) = serde_json::from_slice::<Sealed>(&body) else {
        return bad(StatusCode::BAD_REQUEST, "not a join offer");
    };
    let (Some(salt), Some(nonce), Some(data)) = (unhex(&sealed.salt), unhex(&sealed.nonce), unhex(&sealed.data)) else {
        return bad(StatusCode::BAD_REQUEST, "not a join offer");
    };
    if salt.len() != 16 || nonce.len() != 12 {
        return bad(StatusCode::BAD_REQUEST, "not a join offer");
    }
    let k = match derive(&key, &salt, "kairox-join-accept").await {
        Ok(k) => k,
        Err(m) => return bad(StatusCode::INTERNAL_SERVER_ERROR, m),
    };
    let Ok(nonce) = Nonce::try_from(nonce.as_slice()) else {
        return bad(StatusCode::BAD_REQUEST, "not a join offer");
    };
    let Ok(plain) = Aes256Gcm::new(&k.into()).decrypt(&nonce, data.as_slice()) else {
        wrong_try(&api, ip);
        tracing::warn!(from = %ip, "cluster join: offer sealed with another key");
        return bad(StatusCode::FORBIDDEN, "This server waits with another join key.");
    };
    let Ok(offer) = serde_json::from_slice::<Offer>(&plain) else {
        return bad(StatusCode::BAD_REQUEST, "not a join offer");
    };
    let Some(settings) = api.settings.get().cloned() else {
        return bad(StatusCode::CONFLICT, "This server's settings cannot be changed from the web UI.");
    };
    // Only cluster, role and storage settings may come this way.
    let allowed = |k: &str| k.starts_with("cluster.") || k == "node.role" || k.starts_with("storage.");
    if let Some(k) = offer.settings.keys().find(|k| !allowed(k)) {
        return bad(StatusCode::BAD_REQUEST, format!("unexpected setting {k}"));
    }
    // Storage settings fixed by this server's installer (environment
    // variables, e.g. KAIROX_CASSANDRA=127.0.0.1:9042) stay: there the
    // local Cassandra is the one that joins the storage cluster.
    let mut values = offer.settings;
    values.retain(|k, _| {
        let keep = !(k.starts_with("storage.") && settings.env_locked(k));
        if !keep {
            tracing::info!(key = %k, "cluster join: keeping this server's own value (set by an environment variable)");
        }
        keep
    });
    if let Err(r) = settings.update(values) {
        return (StatusCode::BAD_REQUEST, Json(r)).into_response();
    }
    if let Some(w) = api.join.waiting.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        w.joined = Some(offer.node_id.clone());
    }
    if let Some(h) = api.join.responder.lock().unwrap_or_else(|e| e.into_inner()).take() {
        h.abort();
    }
    tracing::info!(node_id = %offer.node_id, role = %offer.role, from = %ip, "cluster join: settings received; restarting into the cluster");
    match offer.storage {
        Some(sj) => {
            // The Cassandra here joins first (it stops, sets aside its own data
            // and starts again), then KairoX restarts into the cluster.
            let a = api.clone();
            let id = offer.node_id.clone();
            tokio::spawn(async move {
                match crate::storage_join::join_here(&id, sj).await {
                    Ok(m) => tracing::info!("cluster join: {m}"),
                    Err(e) => {
                        tracing::error!("cluster join: this server's Cassandra could not join the storage cluster: {e}")
                    }
                }
                a.request_restart();
            });
        }
        None => restart_soon(&api, false),
    }
    Json(json!({ "node_id": offer.node_id })).into_response()
}

/// UDP socket for searches, on [`PORT`]. Shared, so that several KairoX
/// servers on one host all hear a multicast search.
fn search_socket() -> std::io::Result<tokio::net::UdpSocket> {
    let s = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, Some(socket2::Protocol::UDP))?;
    s.set_reuse_address(true)?;
    s.set_nonblocking(true)?;
    s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, PORT)).into())?;
    tokio::net::UdpSocket::from_std(s.into())
}

/// Answer multicast searches while waiting.
fn start_responder(api: &Ctx) {
    let mut slot = api.join.responder.lock().unwrap_or_else(|e| e.into_inner());
    if slot.as_ref().is_some_and(|h| !h.is_finished()) {
        return;
    }
    let api = api.clone();
    *slot = Some(tokio::spawn(async move {
        let sock = match search_socket() {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(
                    "cluster join: cannot listen for the search on UDP {PORT}: {e}; add this server by address instead"
                );
                return;
            }
        };
        // Listen on every interface, not only the one the kernel would pick.
        let mut joined = 0;
        for iface in local_ipv4s() {
            joined += usize::from(sock.join_multicast_v4(GROUP, iface).is_ok());
        }
        if joined == 0
            && let Err(e) = sock.join_multicast_v4(GROUP, Ipv4Addr::UNSPECIFIED)
        {
            tracing::warn!(
                "cluster join: cannot join multicast group {GROUP}: {e}; add this server by address instead"
            );
            return;
        }
        tracing::info!(group = %GROUP, port = PORT, "cluster join: waiting to be found");
        let mut buf = vec![0u8; 512];
        loop {
            let Ok((n, from)) = sock.recv_from(&mut buf).await else { return };
            let Some(challenge) = std::str::from_utf8(&buf[..n])
                .ok()
                .and_then(|s| s.trim().strip_prefix(FIND_PREFIX))
                .and_then(unhex)
                .filter(|c| c.len() == 16)
            else {
                continue;
            };
            let Some(key) = waiting_key(&api) else { return };
            if let Ok(h) = hello_for(&api, &key, &challenge).await
                && let Ok(b) = serde_json::to_vec(&h)
            {
                let _ = sock.send_to(&b, from).await;
            }
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run-2 field report: Start a cluster advertised the server's other
    /// network address (the one on the multicast route), not the configured
    /// or the one the admin used.
    #[test]
    fn start_address_selection() {
        let lan: IpAddr = "10.0.0.5".parse().unwrap();
        let other: IpAddr = "172.17.0.1".parse().unwrap();
        // Towards 10.0.0.0/8 the LAN address, anywhere else the other one.
        let towards = |to: IpAddr| Some(if to.to_string().starts_with("10.") { lan } else { other });
        let c = |cfg: &str, listen: &str, seeds: &[&str], host: Option<&str>| {
            let seeds: Vec<String> = seeds.iter().map(|s| s.to_string()).collect();
            let a = choose_rpc_address(cfg, listen, &seeds, host.map(|h| h.parse().unwrap()), towards);
            (a.rpc, a.source)
        };
        let s = |a: &str, b: &str| (a.to_string(), b.to_string());
        // Configured wins, with or without a port.
        assert_eq!(
            c("10.9.9.9:7000", "0.0.0.0:8091", &["10.0.0.7:8091"], Some("10.0.0.5")),
            s("10.9.9.9:7000", "configured")
        );
        assert_eq!(c("10.9.9.9", "0.0.0.0:8092", &[], None), s("10.9.9.9:8092", "configured"));
        assert_eq!(c("kx1.plant", "0.0.0.0:8091", &[], None), s("kx1.plant:8091", "configured"));
        // A specific listen address.
        assert_eq!(c("", "10.0.0.8:8091", &[], Some("172.17.0.1")), s("10.0.0.8:8091", "listen"));
        // The interface towards the seeds.
        assert_eq!(c("", "0.0.0.0:8091", &["10.0.0.7:8091"], Some("172.17.0.1")), s("10.0.0.5:8091", "seeds"));
        // No seeds: the address the UI was opened on, loopback skipped.
        assert_eq!(c("", "0.0.0.0:8091", &[], Some("10.0.0.5")), s("10.0.0.5:8091", "browser"));
        assert_eq!(c("", "0.0.0.0:8091", &[], Some("127.0.0.1")), s("172.17.0.1:8091", "route"));
        assert_eq!(c("", "[::]:8091", &[], None).1, "route");
    }

    fn about(cluster: &str, id: &str, server: &str, servers: &[&str]) -> ClusterAbout {
        ClusterAbout {
            cluster: cluster.into(),
            id: id.into(),
            server: server.into(),
            http_port: 8080,
            https: false,
            version: "1".into(),
            servers: servers
                .iter()
                .map(|s| NearbyServer { name: s.to_string(), address: format!("172.17.0.2:{}", 8000 + s.len()) })
                .collect(),
            server_count: servers.len(),
        }
    }

    /// Three projects on one network, two of them with the default name.
    #[test]
    fn clusters_are_told_apart() {
        let at = |ip: &str, a| (format!("{ip}:8080"), a);
        let c = group_clusters(vec![
            at("10.0.0.3", about("kairox", "beef", "c1", &["c1"])),
            at("10.0.0.1", about("kairox", "a1b2", "a1", &["a1", "a2", "a33"])),
            at("10.0.0.2", about("kairox", "a1b2", "a2", &["a2", "a1", "a33"])),
            // The same server heard on a second network.
            at("192.168.1.1", about("kairox", "a1b2", "a1", &["a1", "a2", "a33"])),
            at("10.0.0.4", about("boiler", "0c0c", "b1", &["b1"])),
        ]);
        let got: Vec<_> = c.iter().map(|c| (c.name.as_str(), c.id.as_str(), c.server_count)).collect();
        assert_eq!(got, [("boiler", "0c0c", 1), ("kairox", "a1b2", 3), ("kairox", "beef", 1)]);
        let servers: Vec<_> = c[1].servers.iter().map(|s| (s.name.as_str(), s.address.as_str())).collect();
        assert_eq!(servers, [("a1", "10.0.0.1:8080"), ("a2", "10.0.0.2:8080"), ("a33", "172.17.0.2:8003")]);
    }

    #[tokio::test]
    async fn mark_differs_by_secret() {
        let m = cluster_mark("a-secret-of-one-cluster", "kairox").await.unwrap();
        assert_eq!(m.len(), 4);
        assert_eq!(m, cluster_mark("a-secret-of-one-cluster", "kairox").await.unwrap());
        assert_ne!(m, cluster_mark("a-secret-of-another-cluster", "kairox").await.unwrap());
    }

    #[test]
    fn host_header_ip() {
        let h = |v: &str| {
            let mut m = axum::http::HeaderMap::new();
            m.insert(axum::http::header::HOST, v.parse().unwrap());
            host_ip(&m)
        };
        assert_eq!(h("10.0.0.5:8080"), Some("10.0.0.5".parse().unwrap()));
        assert_eq!(h("10.0.0.5"), Some("10.0.0.5".parse().unwrap()));
        assert_eq!(h("[fe80::1]:8080"), Some("fe80::1".parse().unwrap()));
        assert_eq!(h("kairox.plant:8080"), None);
    }

    #[test]
    fn keys() {
        let k = new_key();
        assert_eq!(k.len(), 9);
        assert_eq!(&k[4..5], "-");
        assert_eq!(normalize(&k).len(), KEY_LEN);
        assert_eq!(normalize(" abcd-efgh "), "ABCDEFGH");
        assert!(normalize(&k).bytes().all(|c| ALPHABET.contains(&c)));
    }

    #[test]
    fn urls() {
        assert_eq!(base_url("10.0.0.5"), "http://10.0.0.5:8080");
        assert_eq!(base_url("10.0.0.5:9000"), "http://10.0.0.5:9000");
        assert_eq!(base_url("http://kx-4:8080/"), "http://kx-4:8080");
        assert_eq!(base_url("kx-4"), "http://kx-4:8080");
    }

    #[test]
    fn hex_round_trip() {
        let b = random::<16>();
        assert_eq!(unhex(&hex(&b)).unwrap(), b);
        assert!(unhex("abc").is_none());
    }

    #[tokio::test]
    async fn proof_needs_the_key() {
        let c = random::<16>();
        let a = proof("ABCD-EFGH", &c, "kx4").await.unwrap();
        assert_eq!(a, proof("abcdefgh", &c, "kx4").await.unwrap());
        assert_ne!(a, proof("ABCD-EFGJ", &c, "kx4").await.unwrap());
        assert_ne!(a, proof("ABCD-EFGH", &random::<16>(), "kx4").await.unwrap());
    }
}
