---
title: Environment variables
description: Environment variables that override the KairoX configuration file.
---

Environment variables override values from the [configuration file](../../reference/configuration/).
They are handy in containers.

| Variable | Overrides | Example |
|---|---|---|
| `KAIROX_CONFIG` | Path of the config file (when `--config` is not given) | `/etc/kairox/kairox.toml` |
| `KAIROX_LISTEN` | `[http] listen` | `0.0.0.0:8080` |
| `KAIROX_ADMIN_LISTEN` | `[http] admin_listen` | `127.0.0.1:8081` |
| `KAIROX_DATA_DIR` | `[node] data_dir` | `/var/lib/kairox` |
| `KAIROX_CASSANDRA` | Selects the Cassandra backend and sets `contact_points` (comma-separated) | `c1:9042,c2:9042,c3:9042` |
| `KAIROX_ACCESS_MODE` | `[security] access_mode` | `authenticated` |
| `KAIROX_AUDIT_REQUIRED` | `[security] audit_required` | `false` (to turn audit-safe changes off while the audit log is down) |
| `KAIROX_UI_DIR` | `[http] ui_dir` | `/usr/share/kairox/ui` |
| `KAIROX_CASSANDRA_PASSWORD` | `[storage.cassandra] password` (keeps it out of the config file, e.g. from a Kubernetes Secret) | |
| `KAIROX_KAFKA_BROKERS` | `[kafka] brokers` (comma-separated) | `k1:9092,k2:9092` |
| `KAIROX_KAFKA_CONSUMER_INDEX` | `[kafka] consumer_index`: a number, or a name ending in `-N` such as a StatefulSet pod name | `kairox-ingest-2` |
| `KAIROX_KAFKA_SASL_PASSWORD` | `[kafka.sasl] password` (keeps it out of files) | `s3cret` |
| `RUST_LOG` | Log filter | `info`, `kairox=debug` |

## Config file lookup

1. `--config <path>` on the command line (the file must exist)
2. `$KAIROX_CONFIG`
3. `/etc/kairox/kairox.toml` if it exists
4. Built-in defaults

Environment overrides are applied after the file is read.

## Signals

| Signal | Effect |
|---|---|
| `SIGTERM`, Ctrl-C | Graceful shutdown: stop accepting, flush the WAL |
| `SIGHUP` | Reload TLS certificates (`systemctl reload kairox`) |
