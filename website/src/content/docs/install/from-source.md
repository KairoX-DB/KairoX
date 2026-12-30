---
title: Build KairoX from source
description: "Build the KairoX server in Rust and its web UI from source."
---

The Rust code and the UI build on Linux, macOS and Windows. Production
targets Linux.

## Tools

| Tool | Version | Linux / WSL2 | Windows |
|---|---|---|---|
| Rust | stable (pinned by `rust-toolchain.toml`) | `curl https://sh.rustup.rs -sSf \| sh` | `winget install Rustlang.Rustup` |
| C toolchain | | `sudo apt install build-essential pkg-config` | Visual Studio 2022 Build Tools with "Desktop development with C++" |
| Node.js | 24 LTS (20.19+ works) | nodesource or `nvm` | `winget install OpenJS.NodeJS.LTS` |
| Docker | optional, for Cassandra | Docker Engine | Docker Desktop (WSL2 backend) |

## Build

```sh
git clone https://github.com/KairoX-DB/KairoX.git && cd KairoX

# server
cargo build --release -p kairox-server     # target/release/kairox

# web UI
cd frontend && npm ci && npm run build      # frontend/dist
```

## Run

```sh
KAIROX_DATA_DIR=./data KAIROX_UI_DIR=./frontend/dist ./target/release/kairox
```

For UI work, run the Vite dev server, which proxies `/api` to port 8080:

```sh
cd frontend && npm run dev                  # http://localhost:5173
```

## Test

```sh
cargo test --workspace                      # unit, conformance, API and golden tests
cargo clippy --workspace --all-targets
cargo fmt --all
cargo bench -p kairox-benches               # criterion benchmarks
```

Cassandra tests run when `KAIROX_TEST_CASSANDRA=127.0.0.1:9042` is set and
are skipped otherwise.

## Repository layout

```
crates/
  kairox-core               data model: tags, values, quality, time units
  kairox-wal                write-ahead log
  kairox-storage            storage traits, in-memory backend, conformance suite
  kairox-storage-cassandra  Cassandra 5 backend
  kairox-kairosdb           reads a KairosDB keyspace, for imports
  kairox-ingest             REST JSON parser
  kairox-query              query engine: filters, group_by, aggregators
  kairox-auth               access modes, API keys, ACLs
  kairox-cluster            node roles, discovery, gossip, shards
  kairox-connector-sdk      SDK for OPC UA / MQTT / ... connectors
  kairox-api                HTTP API (axum)
  kairox-server             the kairox binary and its config
frontend/                   web UI (React, TypeScript, Vite, Tabler)
tests/                      API integration tests, KairosDB golden tests
benches/                    ingest and query benchmarks
deploy/                     Docker, docker-compose, systemd, default config
docs/                       plan, features, architecture, ADRs
website/                    this site (Astro Starlight)
```
