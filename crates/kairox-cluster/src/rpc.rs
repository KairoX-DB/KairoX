//! The node-to-node gRPC API: client pool and server.

use crate::proto::cluster_client::ClusterClient;
use crate::proto::cluster_server::{Cluster as ClusterApi, ClusterServer};
use crate::proto::{
    CommandReply, CommandRequest, ForwardReply, ForwardRequest, GossipReply, GossipRequest, MemberState,
    ReplicateReply, ReplicateRequest,
};
use crate::{Cluster, ClusterConfig, ClusterTls};
use kairox_core::WriteBatch;
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::metadata::MetadataValue;
use tonic::transport::{Certificate, Channel, ClientTlsConfig, Endpoint, Identity, ServerTlsConfig};
use tonic::{Request, Response, Status};

/// Metadata key carrying the cluster secret.
pub const SECRET_HEADER: &str = "x-kairox-cluster";
/// Largest gRPC message between nodes (a forwarded write).
pub const MAX_MESSAGE: usize = 64 << 20;

fn read(path: &std::path::Path, what: &str) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("[cluster.tls] {what} {}: {e}", path.display()))
}

/// Client and server TLS settings from `[cluster.tls]`.
pub fn tls_configs(t: &ClusterTls) -> Result<(ClientTlsConfig, ServerTlsConfig), String> {
    let ca = Certificate::from_pem(read(&t.ca_file, "ca_file")?);
    let id = Identity::from_pem(read(&t.cert_file, "cert_file")?, read(&t.key_file, "key_file")?);
    let client = ClientTlsConfig::new().ca_certificate(ca.clone()).identity(id.clone()).domain_name(&t.server_name);
    let server = ServerTlsConfig::new().identity(id).client_ca_root(ca);
    Ok((client, server))
}

/// Connections to other nodes, made on first use and kept.
pub struct Peers {
    clients: Mutex<HashMap<String, ClusterClient<Channel>>>,
    tls: Option<ClientTlsConfig>,
    secret: MetadataValue<tonic::metadata::Ascii>,
}

impl Peers {
    pub fn new(cfg: &ClusterConfig) -> Result<Peers, String> {
        let tls = cfg.tls.as_ref().map(tls_configs).transpose()?.map(|(c, _)| c);
        let secret = cfg.secret.clone().unwrap_or_default();
        let secret = secret.parse().map_err(|_| "[cluster] secret must be printable ASCII".to_string())?;
        Ok(Peers { clients: Mutex::new(HashMap::new()), tls, secret })
    }

    fn client(&self, addr: &str) -> Result<ClusterClient<Channel>, String> {
        if addr.is_empty() {
            return Err("no address".into());
        }
        let mut m = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = m.get(addr) {
            return Ok(c.clone());
        }
        let scheme = if self.tls.is_some() { "https" } else { "http" };
        let mut ep = Endpoint::from_shared(format!("{scheme}://{addr}"))
            .map_err(|e| e.to_string())?
            .connect_timeout(Duration::from_secs(1))
            .tcp_nodelay(true)
            .http2_keep_alive_interval(Duration::from_secs(30));
        if let Some(t) = &self.tls {
            ep = ep.tls_config(t.clone()).map_err(|e| e.to_string())?;
        }
        let c = ClusterClient::new(ep.connect_lazy())
            .max_decoding_message_size(MAX_MESSAGE)
            .max_encoding_message_size(MAX_MESSAGE);
        m.insert(addr.to_string(), c.clone());
        Ok(c)
    }

    fn request<T>(&self, msg: T) -> Request<T> {
        let mut r = Request::new(msg);
        r.metadata_mut().insert(SECRET_HEADER, self.secret.clone());
        r
    }

    pub async fn gossip(&self, addr: &str, cluster_id: &str, members: Vec<MemberState>) -> Result<GossipReply, String> {
        let mut c = self.client(addr)?;
        let r = c
            .gossip(self.request(GossipRequest { cluster_id: cluster_id.to_string(), members }))
            .await
            .map_err(|s| status_text(&s))?;
        Ok(r.into_inner())
    }

    /// Send an administrator's command to the node at `addr`.
    pub async fn command(&self, addr: &str, req: CommandRequest) -> Result<String, String> {
        let mut c = self.client(addr)?;
        let r = c.command(self.request(req)).await.map_err(|s| s.message().to_string())?;
        Ok(r.into_inner().message)
    }

    pub async fn forward(&self, addr: &str, from: &str, batches: &[WriteBatch]) -> Result<u64, String> {
        let mut c = self.client(addr)?;
        let req = ForwardRequest { batches: kairox_wal::codec::encode(batches), from: from.to_string() };
        let r = c.forward(self.request(req)).await.map_err(|s| status_text(&s))?;
        Ok(r.into_inner().points)
    }
}

impl Peers {
    /// Store a copy of WAL records on `addr` (ADR 0018); returns the highest LSN it holds.
    pub async fn replicate(&self, addr: &str, req: ReplicateRequest) -> Result<u64, String> {
        let mut c = self.client(addr)?;
        let r = c.replicate(self.request(req)).await.map_err(|s| status_text(&s))?;
        Ok(r.into_inner().held_lsn)
    }
}

fn status_text(s: &Status) -> String {
    format!("{:?}: {}", s.code(), s.message())
}

struct Service {
    cluster: Arc<Cluster>,
}

impl Service {
    fn check<T>(&self, r: &Request<T>) -> Result<(), Status> {
        use subtle::ConstantTimeEq;
        let want = self.cluster.cfg.secret.as_deref().unwrap_or_default().as_bytes();
        let got = r.metadata().get(SECRET_HEADER).map(|v| v.as_bytes()).unwrap_or_default();
        if want.is_empty() || !bool::from(got.ct_eq(want)) {
            self.cluster.counters.rejected_calls.fetch_add(1, Relaxed);
            return Err(Status::unauthenticated("wrong or missing cluster secret"));
        }
        Ok(())
    }
}

#[tonic::async_trait]
impl ClusterApi for Service {
    async fn gossip(&self, req: Request<GossipRequest>) -> Result<Response<GossipReply>, Status> {
        self.check(&req)?;
        let r = req.into_inner();
        if r.cluster_id != self.cluster.cfg.cluster_id {
            self.cluster.counters.rejected_calls.fetch_add(1, Relaxed);
            return Err(Status::failed_precondition(format!(
                "this node is in cluster '{}', not '{}'",
                self.cluster.cfg.cluster_id, r.cluster_id
            )));
        }
        self.cluster.merge(r.members);
        let members = self.cluster.snapshot();
        Ok(Response::new(GossipReply { members, now_ms: crate::membership::now_ms(), id: self.cluster.id.clone() }))
    }

    async fn command(&self, req: Request<CommandRequest>) -> Result<Response<CommandReply>, Status> {
        self.check(&req)?;
        let r = req.into_inner();
        tracing::info!(kind = %r.kind, from = %r.from, target = %r.target, role = %r.role, "cluster: command");
        if r.kind == "forget" {
            self.cluster.forget(&r.target);
            return Ok(Response::new(CommandReply { message: format!("{} forgotten", r.target) }));
        }
        match self.cluster.run_command(&r.kind, &r.role) {
            Ok(message) => Ok(Response::new(CommandReply { message })),
            Err(m) => Err(Status::failed_precondition(m)),
        }
    }

    async fn forward(&self, req: Request<ForwardRequest>) -> Result<Response<ForwardReply>, Status> {
        self.check(&req)?;
        let r = req.into_inner();
        let batches = kairox_wal::codec::decode(&r.batches)
            .map_err(|e| Status::invalid_argument(format!("bad forwarded batch: {e}")))?;
        match self.cluster.receive(batches).await {
            Ok(n) => Ok(Response::new(ForwardReply { points: n as u64 })),
            Err(kairox_core::Error::Unavailable(m)) => Err(Status::unavailable(m)),
            Err(e) => Err(Status::internal(e.to_string())),
        }
    }

    async fn replicate(&self, req: Request<ReplicateRequest>) -> Result<Response<ReplicateReply>, Status> {
        self.check(&req)?;
        let r = req.into_inner();
        let Some(store) = self.cluster.replicas() else {
            return Err(Status::failed_precondition("this node keeps no write-ahead log copies"));
        };
        let records = r.records.into_iter().map(|w| (w.lsn, w.payload)).collect();
        match store.receive(&r.from, r.generation, r.flushed, records).await {
            Ok(held) => Ok(Response::new(ReplicateReply { held_lsn: held })),
            Err(e) => Err(Status::unavailable(e.to_string())),
        }
    }
}

/// Serve the node-to-node API on `listener` until `shutdown` completes.
pub async fn serve(
    cluster: Arc<Cluster>,
    listener: tokio::net::TcpListener,
    shutdown: impl Future<Output = ()> + Send,
) -> Result<(), String> {
    let mut b =
        tonic::transport::Server::builder().tcp_nodelay(true).http2_keepalive_interval(Some(Duration::from_secs(30)));
    if let Some(t) = &cluster.cfg.tls {
        let (_, server) = tls_configs(t)?;
        b = b.tls_config(server).map_err(|e| e.to_string())?;
    }
    let svc = ClusterServer::new(Service { cluster })
        .max_decoding_message_size(MAX_MESSAGE)
        .max_encoding_message_size(MAX_MESSAGE);
    b.add_service(svc)
        .serve_with_incoming_shutdown(TcpListenerStream::new(listener), shutdown)
        .await
        .map_err(|e| e.to_string())
}
