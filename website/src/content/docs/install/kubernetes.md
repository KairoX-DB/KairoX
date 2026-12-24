---
title: Install KairoX on Kubernetes with Helm
description: Install KairoX on Kubernetes with the Helm chart, as one StatefulSet or as separate ingest, query and coordinator workloads.
---

The chart is in
[`deploy/helm/kairox`](https://github.com/KairoX-DB/KairoX/tree/main/deploy/helm/kairox)
(its README lists every value). It needs Kubernetes 1.25 or newer and a
Cassandra cluster reachable from the pods.

## Small install

One StatefulSet of all-in-one nodes, each with a volume for its
write-ahead log:

```sh
helm install kx deploy/helm/kairox -n tsdb --create-namespace \
  --set cassandra.contactPoints='{cassandra-0.cassandra:9042,cassandra-1.cassandra:9042}'
kubectl -n tsdb port-forward svc/kx-kairox 8080:8080
```

The admin setup token of the first start is in the pod log
(`kubectl -n tsdb logs kx-kairox-0`).

## Separate roles

```sh
helm install kx deploy/helm/kairox -n tsdb \
  --set mode=cluster \
  --set cassandra.contactPoints='{cassandra-0.cassandra:9042}' \
  --set cassandra.writeDatacenter=dc_write,cassandra.readDatacenter=dc_read
```

| Workload | Kind | Default | Notes |
|---|---|---|---|
| `kx-kairox-ingest` | StatefulSet | 3 pods, 50 Gi volume each | WAL on the volume; PDB `maxUnavailable: 1` |
| `kx-kairox-query` | Deployment | 2 pods | Stateless; PDB `maxUnavailable: 1` |
| `kx-kairox-coordinator` | StatefulSet | 3 pods, 2 Gi | Runs schedules and roll-ups; PDB `minAvailable: 2` |

Services: `kx-kairox` (port 8080, queries and the web UI), `kx-kairox-ingest`
(port 8080, send writes here) and the headless `kx-kairox-cluster`
(TCP 8091, node-to-node gRPC and discovery, not-ready addresses published).

## Security defaults

Pods run as uid 10001, non-root, with a read-only root filesystem, no Linux
capabilities and the RuntimeDefault seccomp profile. `security.accessMode`
defaults to `authenticated`. HTTPS (`httpTls`), TLS to Cassandra
(`cassandra.tls`) and node-to-node mutual TLS (`cluster.tls`) take their
certificates from Secrets; the Cassandra password comes from a Secret as
`KAIROX_CASSANDRA_PASSWORD`.

## Probes

Readiness uses `GET /api/v1/health/check`; liveness and startup use
`GET /api/v1/version`, so a Cassandra outage takes pods out of the Service
without restarting them and their buffered writes stay in the WAL.

## Cluster membership

The `cluster.*` values render a `[cluster]` section (Kubernetes discovery
through the headless Service, a shared secret, mutual TLS) for the cluster
release of KairoX; leave `cluster.enabled` off with builds that do not have
it. See [Scaling and clusters](../../architecture/scaling/).

## Kafka tier

`kafka.enabled=true` with `kafka.brokers` makes ingest (or all) nodes
produce to and consume from the topic, each consuming its share of the
partitions by pod ordinal. See [Kafka tier](../../architecture/kafka/).
