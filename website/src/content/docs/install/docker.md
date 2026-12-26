---
title: Run KairoX with Docker
description: "Run the KairoX time-series database and Cassandra 5 from the ghcr.io image or with Docker Compose."
---

## Image

Releases push a multi-architecture image to the GitHub Container Registry:

```sh
docker pull ghcr.io/kairox-db/kairox:latest      # latest stable release
docker pull ghcr.io/kairox-db/kairox:<version>   # a specific version, without the v
```

The image is based on Debian slim, runs as the non-root user `kairox`
(uid 10001) under `tini`, and contains the binary, the web UI and the default
config.

| Path in the container | Purpose |
|---|---|
| `/etc/kairox/kairox.toml` | Config (mount your own to override) |
| `/var/lib/kairox` | Volume for the WAL and local state |
| `/usr/share/kairox/ui` | Web UI files |

Port: `8080` (HTTP API and UI).

```sh
docker run -d --name kairox \
  -p 8080:8080 \
  -v kairox-data:/var/lib/kairox \
  -e KAIROX_CASSANDRA=cassandra-1:9042,cassandra-2:9042 \
  ghcr.io/kairox-db/kairox:latest
```

`KAIROX_CASSANDRA` selects the Cassandra backend and sets its contact points.
Without it the container uses the in-memory backend. For a full config, mount
a file:

```sh
docker run -d -v $PWD/kairox.toml:/etc/kairox/kairox.toml:ro ... ghcr.io/kairox-db/kairox:latest
```

Get the first-start setup token from the log:

```sh
docker logs kairox 2>&1 | grep setup_token
```

## Docker Compose

The repository ships a compose file with one KairoX node and one Cassandra
5.0.7 node (datacenter `dc_write`):

```sh
git clone https://github.com/KairoX-DB/KairoX.git && cd KairoX
docker compose -f deploy/docker-compose.yml up --build
```

KairoX waits for Cassandra's health check, creates its keyspace and starts on
`http://localhost:8080`. Data lives in the `cassandra-data` and `kairox-data`
volumes.

## Build the image yourself

```sh
docker build -f deploy/docker/Dockerfile -t kairox .
```

The Dockerfile builds the UI with Node 24, the server with the Rust toolchain,
and copies both into a slim runtime image.

## Kubernetes

A Helm chart is available: see [Kubernetes (Helm)](../kubernetes/). Without it,
run the image as a StatefulSet with a persistent volume on `/var/lib/kairox`
and a `terminationGracePeriodSeconds` of at least 60 so the WAL can flush.
