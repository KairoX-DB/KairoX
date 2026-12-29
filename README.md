<p align="center">
  <img src="docs/assets/kairox-banner.png" alt="KairoX: the time series historian built for plants" width="100%">
</p>

<p align="center">
  <a href="https://github.com/KairoX-DB/KairoX/releases/latest"><img src="https://img.shields.io/github/v/release/KairoX-DB/KairoX?color=ff5c8a&label=release" alt="Latest release"></a>
  <a href="https://github.com/KairoX-DB/KairoX/actions/workflows/ci.yml"><img src="https://github.com/KairoX-DB/KairoX/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="License: Apache-2.0"></a>
  <img src="https://img.shields.io/badge/written%20in-Rust-orange?logo=rust" alt="Written in Rust">
  <img src="https://img.shields.io/badge/storage-Cassandra%205-1287b1?logo=apachecassandra&logoColor=white" alt="Cassandra 5">
  <a href="https://github.com/KairoX-DB/KairoX/stargazers"><img src="https://img.shields.io/github/stars/KairoX-DB/KairoX?style=social" alt="GitHub stars"></a>
</p>

<p align="center">
  <b><a href="https://kairox-db.github.io/KairoX/">Website and docs</a></b> ·
  <b><a href="https://kairox-db.github.io/KairoX/install/one-step/">Install in 5 minutes</a></b> ·
  <b><a href="https://kairox-db.github.io/KairoX/benchmarks/kairosdb/">Benchmarks</a></b> ·
  <b><a href="https://github.com/KairoX-DB/KairoX/releases/latest">Download</a></b>
</p>

# KairoX

**An open source time series historian, written in Rust, for sensor, meter and process data.**

KairoX stores years of plant data on Apache Cassandra, scales out as a cluster
for free, and keeps accepting data even when the database is down. It is a
drop-in replacement for [KairosDB](https://kairosdb.github.io/) 1.3 (same REST
API and query JSON), with a web UI, security and clustering built in.

## Why KairoX

| | |
|---|---|
| **1 billion points per hour** | 504M points at ~280,000 points/s on a 3-node cluster, with one server killed mid-run and zero points lost |
| **Never drops data** | Every node has a local write-ahead log. If Cassandra or a peer goes down, ingest continues and replays later |
| **Free scale-out cluster** | Gossip discovery, shards and replication on Cassandra 5. No paid enterprise tier, every feature is Apache-2.0 |
| **Built for plants** | Backfill and imports of old history are normal, not a special case. CSV and KairosDB import included |
| **Batteries included** | Web UI, accounts, API keys, per-metric access rules, login lockout, rollups |
| **Faster than KairosDB** | On an 8-core server: up to 4.7x faster reads and 2.5x faster writes. On a 4-core server: 1.4x to 2.4x faster reads with one meter, about level on most reads with ten, and 1.6x faster writes ([benchmarks and steps to repeat them](https://kairox-db.github.io/KairoX/benchmarks/kairosdb/)) |

## How it compares

| | KairoX | Prometheus | TimescaleDB | InfluxDB 3 Core |
|---|:---:|:---:|:---:|:---:|
| Built for | Plant and sensor history | Server and app monitoring | SQL on Postgres | Metrics and events |
| Scale-out cluster in the free version | ✅ | ❌ add Thanos or Mimir | ❌ multi-node removed in 2.14 | ❌ Enterprise only |
| Keeps ingesting when storage is down | ✅ | ➖ | ❌ | ➖ |
| Backfill of old data | ✅ | ➖ limited window | ✅ | ✅ |
| Web UI, users, API keys, per-metric access | ✅ | ❌ | ➖ | ➖ |
| Every feature open source | ✅ | ✅ | ➖ | ➖ |
| KairosDB API, no client rewrite | ✅ | ❌ | ❌ | ❌ |

✅ built in · ➖ partly or with add-ons · ❌ not in the free version. As of December 2026.

Use Prometheus to monitor Kubernetes, and TimescaleDB when you need SQL joins
with business tables. Use KairoX to keep billions of sensor points for years.

## Quick start

Install KairoX and Cassandra on one Linux server (amd64 or arm64). The zip
includes the Docker image, so it also works offline.

```sh
# the latest release; or set a version by hand, e.g. VERSION=X.Y.Z
VERSION=$(curl -fsSLo /dev/null -w '%{url_effective}' https://github.com/KairoX-DB/KairoX/releases/latest | sed 's/.*v//')
curl -LO https://github.com/KairoX-DB/KairoX/releases/download/v$VERSION/kairox-$VERSION-linux-amd64.zip
unzip kairox-$VERSION-linux-amd64.zip && cd kairox-$VERSION-linux-amd64
sudo ./install.sh
```

The installer prints the web address, admin password and an API key. Then
write and query data with the KairosDB API:

```sh
curl -X POST localhost:8080/api/v1/datapoints \
  -d '[{"name":"plant.pump1.temperature","tags":{"line":"L1"},"datapoints":[[1700000000000,41.6]]}]'

curl -X POST localhost:8080/api/v1/datapoints/query \
  -d '{"start_relative":{"value":1,"unit":"years"},"metrics":[{"name":"plant.pump1.temperature","aggregators":[{"name":"avg","sampling":{"value":1,"unit":"hours"}}]}]}'
```

Clusters, Docker Compose, Kubernetes (Helm) and systemd installs are in the
[installation guide](https://kairox-db.github.io/KairoX/install/).

## Features

- **KairosDB-compatible REST API**: datapoints, queries, tags, metric names, deletes
- **Aggregators**: avg, min, max, sum, count, percentiles (exact), rate, diff, and more
- **Per series and across series**: aggregate each series along time, then combine the series per time slot, such as the total of all meters per hour ([guide](https://kairox-db.github.io/KairoX/guides/across-series/))
- **Rollups** for long-term downsampled history, and **data quality** per value (OPC UA style)
- **Cluster**: gossip discovery, separate ingest and query nodes, leader-run jobs, snapshots
- **Security**: local accounts, API keys, per-metric ACLs, login lockout, TLS
- **Operations**: health checks, Prometheus `/metrics` endpoint, `kairoxctl` CLI, per-user query and ingest limits
- **AI assistants**: a built-in, read-only MCP server lets Claude and others answer questions about your data ([guide](https://kairox-db.github.io/KairoX/connectors/ai-assistants/))
- **Connector SDK**: a gRPC interface for OPC UA, MQTT and other plant protocols (connectors ship separately)
- **Optional Kafka or Redpanda tier** in front of storage

See the full [feature list](docs/features.md) and the [roadmap](docs/roadmap.md).

## Build from source

```sh
KAIROX_DATA_DIR=./data cargo run            # server on http://localhost:8080
cd frontend && npm install && npm run dev   # web UI dev server on :5173
docker compose -f deploy/docker-compose.yml up --build   # with Cassandra 5
```

More in the [development guide](docs/development.md).

## Repository layout

```
crates/
  kairox-core               data model: tags, values, quality, time units
  kairox-wal                write-ahead log (buffering while Cassandra is down)
  kairox-storage            storage traits, in-memory backend, conformance suite
  kairox-storage-cassandra  Cassandra 5 backend 
  kairox-ingest             REST JSON parser
  kairox-query              query engine: filters, group_by, aggregators, across-series
  kairox-auth               access modes, API keys, ACLs
  kairox-cluster            node roles, discovery, gossip, shards 
  kairox-connector-sdk      SDK for OPC UA / MQTT / ... connectors 
  kairox-api                HTTP API (axum)
  kairox-server             the `kairox` binary and its config
frontend/                   web UI (npm, React, Vite, Tabler)
tests/                      API integration tests, KairosDB golden tests
benches/                    ingest and query benchmarks (criterion)
deploy/                     Docker, docker-compose, systemd, default config
docs/                       plan, features, architecture, roadmap, releasing, ADRs
website/                    project website and docs (Astro Starlight, GitHub Pages)
scripts/github/             creates milestones, labels, issues, Projects board
.github/                    CI and release workflows, issue templates, backlog.json
```

## Documentation

User docs, install guides, benchmarks and the roadmap are at
**https://kairox-db.github.io/KairoX/** (source in [website/](website/)).

- [Architecture](docs/architecture.md) and [decision records](docs/adr/)
- [Feature list](docs/features.md) and [roadmap](docs/roadmap.md)
- [Development setup](docs/development.md)
- [Releasing](docs/releasing.md) and [CHANGELOG](CHANGELOG.md)

## Contributing

Bug reports, benchmarks on your hardware and pull requests are all welcome.
Open an [issue](https://github.com/KairoX-DB/KairoX/issues) to start.

## Thanks

KairoX exists thanks to [KairosDB](https://github.com/kairosdb/kairosdb) and
its creator Brian Hawkins. Its API design has held up so well that KairoX keeps it.

## License

[Apache-2.0](LICENSE), same as KairosDB. Every feature is open source.
