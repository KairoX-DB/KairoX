//! A new server's own Cassandra joins the storage cluster, through the
//! storage helper next to each Cassandra ([`kairox_helper`]). KairoX never
//! controls Docker or the operating system itself.
//!
//! Adding a server (see [`crate::join`]) with both helpers present:
//! 1. The cluster side makes sure its own Cassandra listens on the server's
//!    address (the first time only: it restarts once), and refuses while
//!    another Cassandra is still joining or leaving: one at a time.
//! 2. The sealed offer carries the storage cluster's seeds, name and datacenter.
//! 3. The new server asks its helper to join: its own earlier data is kept
//!    aside, it starts empty and copies its share from the others.
//!
//! The number of copies is the administrator's choice: ALTER KEYSPACE, then
//! every server's helper copies (repair) or drops (cleanup) data to match.

use crate::join::bad;
use crate::{Api, Ctx};
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use kairox_helper::{Client, JobRequest, JoinRequest, OpenRequest};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use utoipa::ToSchema;

/// The helper on this server, if one is installed.
pub fn helper() -> Option<Client> {
    let socket = std::env::var("KAIROX_HELPER_SOCKET").unwrap_or_else(|_| kairox_helper::DEFAULT_SOCKET.into());
    let c = Client::new(socket);
    c.present().then_some(c)
}

/// What a new server needs to join the storage cluster (inside the sealed offer).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageJoin {
    /// The new server's own address, as the cluster reached it.
    pub address: String,
    pub seeds: Vec<String>,
    pub cluster_name: String,
    pub datacenter: String,
}

/// Host part of `host:port` (IPv6 in brackets allowed).
pub fn host_of(a: &str) -> String {
    let a = a.trim();
    if let Some(r) = a.strip_prefix('[') {
        return r.split(']').next().unwrap_or(r).to_string();
    }
    match a.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !h.contains(':') => h.to_string(),
        _ => a.to_string(),
    }
}

/// This server's own address as the cluster knows it.
fn own_address(api: &Api) -> Option<String> {
    let c = api.cluster()?;
    let me = c.members().into_iter().next()?;
    Some(host_of(&me.rpc))
}

/// Cluster side, before sealing the offer: `Ok(None)` when storage is not
/// joined this way (no helper here, or the candidate has none).
pub async fn prepare(api: &Api, candidate: &str, candidate_helper: bool) -> Result<Option<StorageJoin>, String> {
    let (Some(h), true) = (helper(), candidate_helper) else { return Ok(None) };
    let mut s = h.status().await?;
    if !s.running {
        return Err("This server's Cassandra is not running.".into());
    }
    if let Some(n) = s.nodes.iter().find(|n| n.state != "UN") {
        return Err(format!(
            "Storage server {} is {}; add the next server when it is done (one at a time).",
            n.address,
            state_text(&n.state)
        ));
    }
    if !s.open {
        let me = own_address(api).ok_or("This server's own address is unknown.")?;
        h.open(&OpenRequest { address: me.clone() }).await?;
        // Wait until it answers again on its new address.
        let until = tokio::time::Instant::now() + Duration::from_secs(240);
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            if let Ok(n) = h.status().await
                && n.running
                && n.nodes.iter().any(|x| x.address == me && x.state == "UN")
            {
                s = n;
                break;
            }
            if tokio::time::Instant::now() > until {
                return Err("This server's Cassandra did not come back within 4 minutes; see its log.".into());
            }
        }
    }
    let host = host_of(candidate);
    let address = match host.parse::<std::net::IpAddr>() {
        Ok(_) => host,
        Err(_) => tokio::net::lookup_host((host.as_str(), 0))
            .await
            .ok()
            .and_then(|mut a| a.next())
            .map(|a| a.ip().to_string())
            .ok_or_else(|| format!("Cannot find the address of {host}."))?,
    };
    let seeds: Vec<String> = s.nodes.iter().filter(|n| n.state == "UN").map(|n| n.address.clone()).take(3).collect();
    Ok(Some(StorageJoin {
        address,
        seeds,
        cluster_name: if s.cluster_name.is_empty() { "kairox".into() } else { s.cluster_name },
        datacenter: if s.datacenter.is_empty() {
            api.setting_str("storage.cassandra.write_datacenter")
        } else {
            s.datacenter
        },
    }))
}

/// New-server side, after the settings are saved: the helper joins, then
/// KairoX restarts into the cluster.
pub async fn join_here(node_id: &str, j: StorageJoin) -> Result<String, String> {
    let h = helper().ok_or("no storage helper on this server")?;
    let rack: String =
        node_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    h.join(&JoinRequest {
        address: j.address,
        seeds: j.seeds,
        cluster_name: j.cluster_name,
        datacenter: j.datacenter,
        rack,
    })
    .await
}

pub fn state_text(s: &str) -> &'static str {
    match s {
        "UN" => "up",
        "UJ" => "joining",
        "UL" => "leaving",
        "UM" => "moving",
        s if s.starts_with('D') => "down",
        _ => "busy",
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct StorageControl {
    /// A storage helper runs next to this server's Cassandra.
    pub helper: bool,
    /// What the helper reports (address, seeds, nodes, data moving, job).
    #[schema(value_type = Object)]
    pub status: Option<kairox_helper::Status>,
    pub problem: Option<String>,
}

#[utoipa::path(get, path = "/api/v1/cluster/storage/control", tag = "cluster",
    responses((status = 200, description = "This server's storage helper and what it sees", body = StorageControl)))]
pub async fn control(State(_api): State<Ctx>) -> Json<StorageControl> {
    let Some(h) = helper() else {
        return Json(StorageControl { helper: false, status: None, problem: None });
    };
    match h.status().await {
        Ok(s) => Json(StorageControl { helper: true, status: Some(s), problem: None }),
        Err(e) => Json(StorageControl { helper: true, status: None, problem: Some(e) }),
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CopiesBody {
    /// Copies of every point: 1, 2 or 3.
    pub copies: u32,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CopiesResult {
    pub message: String,
}

/// Run a helper job here (`repair`, `cleanup`, `decommission`).
pub async fn job_here(kind: &str, keyspaces: Vec<String>) -> Result<String, String> {
    let h = helper().ok_or("no storage helper on this server")?;
    h.job(&JobRequest { kind: kind.into(), keyspaces }).await
}

#[utoipa::path(post, path = "/api/v1/cluster/storage/copies", tag = "cluster", request_body = CopiesBody,
    responses((status = 200, description = "Changed; the data is being copied or dropped to match", body = CopiesResult),
        (status = 409, description = "More copies than storage servers")))]
pub async fn set_copies(State(api): State<Ctx>, Json(b): Json<CopiesBody>) -> Response {
    if !(1..=3).contains(&b.copies) {
        return bad(StatusCode::BAD_REQUEST, "copies must be 1, 2 or 3");
    }
    let topology = match api.store.topology().await {
        Ok(Some(t)) => t,
        Ok(None) => return bad(StatusCode::CONFLICT, "This storage keeps no copies (not Cassandra)."),
        Err(e) => return bad(StatusCode::SERVICE_UNAVAILABLE, e.to_string()),
    };
    let dc = topology.write_datacenter.clone();
    let servers = topology.nodes.iter().filter(|n| n.datacenter.as_deref() == Some(dc.as_str())).count();
    if b.copies as usize > servers {
        return bad(
            StatusCode::CONFLICT,
            format!("There are {servers} storage server(s); {} copies need at least {} of them.", b.copies, b.copies),
        );
    }
    let before = topology.keyspaces.first().and_then(|k| k.replication.get(&dc).copied()).unwrap_or(0);
    let keyspaces = match api.store.set_copies(b.copies).await {
        Ok(k) => k,
        Err(e) => return bad(StatusCode::SERVICE_UNAVAILABLE, e.to_string()),
    };
    // Every server copies what it should now hold (more copies) or drops
    // what it no longer holds (fewer).
    let job = if b.copies > before {
        "repair"
    } else if b.copies < before {
        "cleanup"
    } else {
        ""
    };
    let mut told = vec![];
    let mut failed = vec![];
    if !job.is_empty() {
        match api.cluster().cloned() {
            Some(c) => {
                let members = c.members();
                for m in members.iter().filter(|m| m.alive) {
                    let r = if m.id == members[0].id {
                        job_here(job, keyspaces.clone()).await
                    } else {
                        c.command(&m.id, "storage-job", job).await
                    };
                    match r {
                        Ok(_) => told.push(m.id.clone()),
                        Err(e) => failed.push(format!("{}: {e}", m.id)),
                    }
                }
            }
            None => match job_here(job, keyspaces.clone()).await {
                Ok(_) => told.push("this server".into()),
                Err(e) => failed.push(e),
            },
        }
    }
    let mut msg = format!("Every point is now kept {} time{}.", b.copies, if b.copies == 1 { "" } else { "s" });
    if !told.is_empty() {
        msg += &format!(
            " {} the existing data on {}; see the progress on the Storage page.",
            if job == "repair" { "Copying" } else { "Dropping extra copies of" },
            told.join(", ")
        );
    }
    if !failed.is_empty() {
        msg += &format!(
            " Not started on: {}. Run nodetool {job} there by hand, or install the storage helper.",
            failed.join("; ")
        );
    }
    crate::auth::noted(Json(CopiesResult { message: msg }).into_response(), None, format!("copies {}", b.copies))
}

#[cfg(test)]
mod tests {
    #[test]
    fn hosts() {
        assert_eq!(super::host_of("10.0.0.5:8091"), "10.0.0.5");
        assert_eq!(super::host_of("10.0.0.5"), "10.0.0.5");
        assert_eq!(super::host_of("[fe80::1]:8091"), "fe80::1");
        assert_eq!(super::host_of("kx-4:8080"), "kx-4");
    }
}
