# KairoX Helm chart

Runs KairoX on Kubernetes, either as one StatefulSet of all-in-one nodes or
as separate ingest, query and coordinator workloads.

```sh
helm install kx deploy/helm/kairox -n tsdb --create-namespace \
  --set cassandra.contactPoints='{cassandra-0.cassandra:9042,cassandra-1.cassandra:9042}'
```

Without `cassandra.contactPoints` the nodes use the in-memory backend, which
is for trying the chart out only.

## Modes

| `mode` | Workloads |
|---|---|
| `all` (default) | StatefulSet `<release>-kairox` of `role = "all"` nodes (`all.replicas`, default 1), each with its own volume for the WAL |
| `cluster` | StatefulSet `<release>-kairox-ingest` (WAL on a PVC per pod, default 3), Deployment `<release>-kairox-query` (stateless, default 2), StatefulSet `<release>-kairox-coordinator` (3) |

Each role gets its own ConfigMap `<release>-kairox-<role>` holding
`/etc/kairox/kairox.toml`. Pods restart when it changes (checksum annotation).

## Services

| Service | Ports | Selects |
|---|---|---|
| `<release>-kairox` | TCP 8080 (HTTP API and web UI) | `all` nodes, or query nodes in cluster mode |
| `<release>-kairox-ingest` | TCP 8080 | ingest nodes (cluster mode): send writes here |
| `<release>-kairox-cluster` | TCP 8091, headless, `publishNotReadyAddresses: true` | every node of the release |

The headless Service is the discovery point for node-to-node traffic:
membership (push-pull gossip) and write forwarding both run over gRPC on
TCP 8091, with mutual TLS and a shared cluster secret. A node resolves
`<release>-kairox-cluster.<namespace>.svc.cluster.local` to find its peers.
Not-ready addresses are published so a new cluster can form before any node
is ready.

## Cluster settings (forward-looking)

The `[cluster]` section is rendered only with `cluster.enabled=true`, and it
needs a KairoX build that includes the cluster release: builds without it
refuse an unknown `[cluster]` section (every config section rejects unknown
keys). The chart renders:

```toml
[cluster]
enabled = true
cluster_id = "kairox"                       # cluster.clusterId
rpc_listen = "0.0.0.0:8091"                 # cluster.rpcPort
discovery = { method = "kubernetes", namespace = "<release namespace>", service = "<release>-kairox-cluster" }
[cluster.tls]                               # cluster.tls.enabled
ca_file = "/etc/kairox/tls/cluster/ca.crt"
cert_file = "/etc/kairox/tls/cluster/tls.crt"
key_file = "/etc/kairox/tls/cluster/tls.key"
server_name = "kairox-node"                 # cluster.tls.serverName
```

and these per-pod environment variables:

| Variable | Value |
|---|---|
| `KAIROX_NODE_ID` | the pod name (`node_id`) |
| `KAIROX_CLUSTER_SECRET` | from Secret `cluster.secret.existingSecret` (key `cluster.secret.key`), or a Secret the chart creates (from `cluster.secret.value`, else 48 random characters kept across upgrades) |
| `KAIROX_CLUSTER_RPC_ADVERTISE` | `<pod IP>:8091` |
| `KAIROX_CLUSTER_HTTP_ADVERTISE` | `<pod IP>:8080` |

The node-to-node certificate (Secret `cluster.tls.secretName` with
`ca.crt`, `tls.crt`, `tls.key`) must be valid for `cluster.tls.serverName`,
so one certificate serves every pod.

## Values

| Key | Default | Meaning |
|---|---|---|
| `mode` | `all` | `all` or `cluster` |
| `image.repository`, `image.tag` | `ghcr.io/kairox-db/kairox`, `latest` | Image. Pin `image.tag` to a version in production, so every node runs the same one |
| `cassandra.contactPoints` | `[]` | Cassandra nodes, `host:port` |
| `cassandra.keyspace`, `securityKeyspace` | `kairox`, `kairos_security` | Keyspaces |
| `cassandra.writeDatacenter`, `readDatacenter` | `dc_write`, same | Datacenters for writes and queries |
| `cassandra.replication` | `{}` | Copies per datacenter when KairoX creates the keyspace, e.g. `{dc_write: 3, dc_read: 3}` |
| `cassandra.username`, `passwordSecret`, `passwordKey` | | Login; the password comes from a Secret as `KAIROX_CASSANDRA_PASSWORD` |
| `cassandra.tls.*` | off | Secret with `ca.crt` (and `tls.crt`, `tls.key` when `clientCertificate`) |
| `security.accessMode` | `authenticated` | `passwordless`, `mixed` or `authenticated` |
| `httpTls.enabled`, `secretName` | off | HTTPS on 8080 from a `kubernetes.io/tls` Secret; probes switch to HTTPS |
| `wal.maxBytes`, `segmentBytes`, `sync` | 10 GiB, 64 MiB, `fsync` | Write-ahead log; keep `maxBytes` below the volume size |
| `jobs.storage` | | Object storage for job files (`s3://...`); credentials through `extraEnv` or the pod's role |
| `kafka.*` | off | Kafka / Redpanda tier: `brokers`, `topic`, `mode` (`both` by default), `partitions`, `replicationFactor`, `compression` |
| `cluster.*` | off | See above |
| `extraConfig` | | Raw TOML appended to every role's config |
| `all`, `ingest`, `query`, `coordinator` | | `replicas`, `resources`, `persistence` (not for query), `pdb`, `nodeSelector`, `tolerations`, `affinity` |
| `service.type`, `port`, `annotations` | `ClusterIP`, 8080 | HTTP Services |
| `probes.*` | | See below |
| `podSecurityContext`, `securityContext` | uid 10001, non-root, read-only root FS, no capabilities, seccomp RuntimeDefault | |
| `extraEnv` | `[]` | More environment variables |

Defaults per role in cluster mode:

| Role | Replicas | Volume | PDB |
|---|---|---|---|
| ingest | 3 | 50 Gi (WAL) | `maxUnavailable: 1` |
| query | 2 | none (`emptyDir`) | `maxUnavailable: 1` |
| coordinator | 3 | 2 Gi | `minAvailable: 2` |

## Probes

- Readiness: `GET /api/v1/health/check` (204 when storage answers). A node
  that cannot reach Cassandra leaves the Service.
- Liveness and startup: `GET /api/v1/version`. Liveness does not use the
  health check on purpose: a Cassandra outage must not restart ingest pods,
  whose WAL holds the writes buffered during the outage.

## Kafka tier

With `kafka.enabled=true` ingest nodes (or `all` nodes) get a `[kafka]`
section with `consumer_count` equal to their replica count, and
`KAIROX_KAFKA_CONSUMER_INDEX` set to the pod name, so pod `...-ingest-2`
consumes the partitions `p % 3 == 2`. Changing the replica count changes the
assignment; partitions of a scaled-down pod are picked up by the new
assignment after the remaining pods restart (rolling update). See
[ADR 0015](../../../docs/adr/0015-kafka-tier.md).

## Notes

- Schedules and roll-ups run on coordinators (cluster mode) or on every
  `all` node. Until the cluster release brings leader election, run one
  coordinator, or one `all` node, if scheduled jobs must not run twice.
- Query pods keep settings changed in the UI and job files in an
  `emptyDir`; use `jobs.storage` for job files and the config file (values)
  for settings.
- Read-only root filesystem: the node writes only to `/var/lib/kairox`
  (volume) and `/tmp` (`emptyDir`).

Validate: `helm lint deploy/helm/kairox` and
`helm template kx deploy/helm/kairox --set mode=cluster`.
