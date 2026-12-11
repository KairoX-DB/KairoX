//! Finding the other nodes: seed addresses, DNS, Kubernetes headless
//! Services and multicast DNS.

use crate::{Cluster, Discovery};
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::Arc;

/// mDNS service type nodes announce themselves under.
pub const MDNS_SERVICE: &str = "_kairox._tcp.local.";

/// The names to resolve for `d`.
pub fn seed_names(d: &Discovery) -> Vec<String> {
    match d {
        Discovery::Seeds { seeds } => seeds.clone(),
        Discovery::Dns { name } => vec![name.clone()],
        Discovery::Kubernetes { service, namespace, port } => {
            vec![format!("{service}.{namespace}.svc.cluster.local:{port}")]
        }
        Discovery::Mdns => vec![],
    }
}

/// Every address the discovery names resolve to now, as `ip:port`. Names
/// that do not resolve are skipped (logged at debug level).
pub async fn seed_addrs(d: &Discovery) -> Vec<String> {
    let mut out = vec![];
    for name in seed_names(d) {
        match tokio::net::lookup_host(&name).await {
            Ok(addrs) => {
                for a in addrs {
                    let a = a.to_string();
                    if !out.contains(&a) {
                        out.push(a);
                    }
                }
            }
            Err(e) => tracing::debug!(seed = %name, "cluster discovery: {e}"),
        }
    }
    out
}

/// `listen` as other nodes should dial it: an unspecified IP (`0.0.0.0`,
/// `[::]`) becomes this host's address on the route to the first seed (or
/// to the internet when there is none). No packet is sent.
pub fn advertise_addr(listen: &str, d: &Discovery) -> Result<String, String> {
    let addr: SocketAddr = listen
        .to_socket_addrs()
        .map_err(|e| format!("cluster: listen address {listen}: {e}"))?
        .next()
        .ok_or_else(|| format!("cluster: listen address {listen} does not resolve"))?;
    if !addr.ip().is_unspecified() {
        return Ok(addr.to_string());
    }
    let probe = seed_names(d)
        .iter()
        .find_map(|s| s.to_socket_addrs().ok().and_then(|mut a| a.next()))
        .unwrap_or_else(|| SocketAddr::from(([192, 0, 2, 1], 9)));
    let bind: SocketAddr = if probe.is_ipv4() { ([0, 0, 0, 0], 0).into() } else { "[::]:0".parse().expect("addr") };
    let ip = UdpSocket::bind(bind)
        .and_then(|s| {
            s.connect(probe)?;
            s.local_addr()
        })
        .map(|a| a.ip())
        .map_err(|e| format!("cluster: cannot tell this host's address ({e}); set rpc_advertise and http_advertise"))?;
    Ok(SocketAddr::new(ip, addr.port()).to_string())
}

/// Announce this node over mDNS and add every node of the same cluster
/// that answers to the gossip seeds.
pub(crate) fn spawn_mdns(c: &Arc<Cluster>) {
    use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
    let daemon = match ServiceDaemon::new() {
        Ok(d) => d,
        Err(e) => {
            tracing::error!("cluster: mdns: {e}");
            return;
        }
    };
    let rpc: SocketAddr = match c.rpc_addr().parse() {
        Ok(a) => a,
        Err(e) => {
            tracing::error!(rpc = c.rpc_addr(), "cluster: mdns needs an IP rpc address: {e}");
            return;
        }
    };
    let cluster_id = c.cfg.cluster_id.clone();
    let instance: String = c.id().chars().map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' }).collect();
    let props = [("cluster", cluster_id.as_str()), ("node", c.id())];
    match ServiceInfo::new(MDNS_SERVICE, &instance, &format!("{instance}.local."), rpc.ip(), rpc.port(), &props[..]) {
        Ok(info) => {
            if let Err(e) = daemon.register(info) {
                tracing::error!("cluster: mdns register: {e}");
            }
        }
        Err(e) => tracing::error!("cluster: mdns service: {e}"),
    }
    let rx = match daemon.browse(MDNS_SERVICE) {
        Ok(r) => r,
        Err(e) => {
            tracing::error!("cluster: mdns browse: {e}");
            return;
        }
    };
    let weak = Arc::downgrade(c);
    std::thread::Builder::new()
        .name("kairox-mdns".into())
        .spawn(move || {
            let _daemon = daemon;
            while let Ok(ev) = rx.recv() {
                let Some(c) = weak.upgrade() else { return };
                if let ServiceEvent::ServiceResolved(info) = ev {
                    if info.get_property_val_str("cluster") != Some(cluster_id.as_str()) {
                        continue;
                    }
                    let mut found = c.found.lock().unwrap_or_else(|e| e.into_inner());
                    for ip in info.get_addresses() {
                        found.insert(SocketAddr::new(ip.to_ip_addr(), info.get_port()).to_string());
                    }
                }
            }
        })
        .map(|_| ())
        .unwrap_or_else(|e| tracing::error!("cluster: mdns thread: {e}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let k = Discovery::Kubernetes { service: "kx".into(), namespace: "plant".into(), port: 8091 };
        assert_eq!(seed_names(&k), vec!["kx.plant.svc.cluster.local:8091"]);
        assert!(seed_names(&Discovery::Mdns).is_empty());
        assert_eq!(advertise_addr("10.1.2.3:8091", &Discovery::Mdns).unwrap(), "10.1.2.3:8091");
        let a = advertise_addr("0.0.0.0:8091", &Discovery::Seeds { seeds: vec!["127.0.0.1:9".into()] }).unwrap();
        assert_eq!(a, "127.0.0.1:8091");
    }

    #[tokio::test]
    async fn resolves_seeds() {
        let d =
            Discovery::Seeds { seeds: vec!["127.0.0.1:8091".into(), "localhost:8092".into(), "nope.invalid:1".into()] };
        let a = seed_addrs(&d).await;
        assert!(a.contains(&"127.0.0.1:8091".to_string()));
        assert!(a.iter().any(|x| x.ends_with(":8092")));
    }
}
