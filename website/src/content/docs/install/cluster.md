---
title: Run a KairoX cluster
description: Join several KairoX servers into one cluster that shares writes and takes over from a server that stops.
---

A cluster is several KairoX servers that act as one. Every server accepts
writes and queries; each series belongs to one ingest server, which keeps it
in its write-ahead log until Cassandra has it. When a server stops, the
others take over its series within seconds.

:::tip[Prefer the web UI?]
[Set up a cluster](../cluster-setup/) shows how to build a
cluster from the web UI with a one-time join key, step by step with
screenshots. This page covers the config-file setup.
:::

## Before you start

- **Cassandra storage.** All servers share one Cassandra cluster (the
  memory backend cannot be clustered).
- **The cluster port**, TCP 8091 by default, open between the servers only.
- **A secret** of at least 16 characters, the same on every server.

## Configure each server

```toml
[node]
role = "all"                 # or ingest, query, coordinator

[storage]
backend = "cassandra"
[storage.cassandra]
contact_points = ["cassandra-1:9042", "cassandra-2:9042"]

[cluster]
enabled = true
node_id = "kairox-1"         # unique, stable across restarts; default the host name
secret = "..."               # or $KAIROX_CLUSTER_SECRET
discovery = { method = "seeds", seeds = ["kairox-1:8091", "kairox-2:8091"] }
```

The same settings are on the **Settings → Cluster** page; they apply after a
restart.

| Discovery | Use it when | Settings |
|---|---|---|
| `seeds` | Fixed servers | `seeds = ["host:8091", ...]`: two or three are enough |
| `dns` | A DNS name lists the servers | `name = "kairox.plant.example:8091"` |
| `kubernetes` | Pods behind a headless Service | `service`, `namespace`, `port` |
| `mdns` | Labs and small sites on one network | none |

Only the first contact needs discovery; after that the servers tell each
other about the rest.

## Roles

| Role | Takes writes for its shards | Runs roll-ups and schedules |
|---|---|---|
| `all` | yes | when it is the leader |
| `ingest` | yes | no |
| `query` | no: forwards every write | no |
| `coordinator` | no | when it is the leader |

One server holds the leader lease (a row in Cassandra, renewed every 5
seconds) and runs roll-ups and scheduled jobs. If it stops, another server
takes over within 15 seconds.

## Secure the cluster port

The secret alone keeps strangers out, but it and the forwarded points cross
the network in clear text. On any network others share, turn on mutual TLS:

```toml
[cluster.tls]
ca_file = "/etc/kairox/tls/cluster-ca.pem"
cert_file = "/etc/kairox/tls/cluster.pem"
key_file = "/etc/kairox/tls/cluster.key"
server_name = "kairox-node"   # every server's certificate carries this DNS name
```

## Read and write datacenters

With two Cassandra datacenters, ingest writes to `write_datacenter` at
LOCAL_QUORUM and queries read from `read_datacenter`. Set
`read_consistency = "local_one"` for faster dashboards that may lag the
newest writes by a moment.

## Copies of unsaved writes

Each server keeps a copy of its write-ahead log on one other server
(**Settings → Cluster → Copy unsaved writes to another server**, on by
default). If a server dies, disk and all, before its writes reach
Cassandra, the server holding the copy stores them as soon as the cluster
declares the dead one gone. Nothing needs to be done by hand.

**Confirm writes** chooses when the sender hears that a write worked:
*after the copy* (default, safest; about one network round trip more) or
*after the local save* (the copy follows a moment later). If the other
server does not answer within 2 seconds, writes are confirmed with the local
save only until it answers again. The **Servers** page shows, per server,
where its copy is, how far it is behind, and the copies it holds for others.
Details: [ADR 0018](https://github.com/KairoX-DB/KairoX/blob/main/docs/adr/0018-wal-peer-replication.md).

## Watch it

- **Cluster** in the web UI: servers up, the leader, ingest and log backlog
  and disk use per server, and the 64 × 64 shard map.
- **Cluster → Storage**: the Cassandra side, snitch, version, datacenters,
  racks, nodes and the replication of each keyspace, with advice such as
  "disk over 80%: add a storage node or compress existing data" or
  "replication factor higher than the nodes". `GET /api/v1/cluster/storage`
  returns it as JSON. How to grow: [Scale to N nodes](../scale/).
- `GET /api/v1/cluster` (admin) returns the same as JSON.
- Prometheus: `kairox_cluster_members_alive`, `kairox_cluster_leader`,
  `kairox_cluster_forwarded_points_total`,
  `kairox_cluster_fallback_points_total` (points kept on the receiving
  server because the owner was down), `kairox_cluster_rejected_calls_total`,
  `kairox_wal_replication_lag_records` and `kairox_wal_replication_up` (the
  copy of this server's log), `kairox_wal_copies_bytes` and
  `kairox_wal_copies_replayed_points_total` (copies held for others).

## Limits

- Queries read Cassandra plus the answering server's own write-ahead log
  tail, so points it holds that are not in Cassandra yet are included. Points
  still in *another* server's log (while Cassandra is behind) show up once
  that server has flushed them. The newest reading that
  [swinging door](../../guides/compression/) keeps in memory is asked from the
  other servers, so it shows at once on all of them.
- Shards are placed automatically; to drain a server, stop it.
