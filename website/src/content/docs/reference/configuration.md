---
title: KairoX configuration reference
description: "Every section of the kairox.toml configuration file, with defaults: HTTP, storage, write-ahead log, jobs, security and Kafka."
---

KairoX reads a TOML file, by default `/etc/kairox/kairox.toml`. Settings are
applied in this order, later ones winning: built-in defaults, the file, then
[environment variables](../../reference/environment/). Unknown keys are an
error, so typos are caught at start.

In phase 2 every setting will also be editable in the web UI.

## `[node]`

| Key | Default | Meaning |
|---|---|---|
| `role` | `"all"` | `ingest`, `query`, `coordinator` or `all`. Roles take effect in a cluster. |
| `data_dir` | `"/var/lib/kairox"` | WAL and local state. Must be a local disk, not NFS. |

## `[http]`

| Key | Default | Meaning |
|---|---|---|
| `listen` | `"0.0.0.0:8080"` | Address for the REST API, `/metrics` and (by default) the UI |
| `ui_dir` | `/usr/share/kairox/ui` if present | Built web UI files |
| `admin_listen` | not set | Separate address for the web UI and the login, password and API key endpoints, e.g. `"127.0.0.1:8081"`. When set, `listen` serves only the data API and `/metrics` |
| `max_concurrent_queries` | 2 × CPUs | Queries running at once; writes never wait for a slot |
| `query_queue_timeout_secs` | `10` | How long a query waits for a slot before it gets 503 |
| `query_cache_points` | `2000000` | Points the query cache (`cache_time`) holds in all, about 50 MB; oldest entries go first. `0` turns the cache off |
| `stamp_server_time` | `false` | Give every value written over HTTP without a server timestamp the time KairoX received it. Costs 8 bytes per stored value |
| `mcp` | `true` | Let AI assistants read data at `/mcp`, with the same credentials and access rules as the REST API. See [Connect an AI assistant](../../connectors/ai-assistants/) |
| `max_clock_drift_secs` | `300` | Points further ahead of the server clock are counted (`kairox_future_points_total`) and logged once a minute |
| `self_signed_tls` | `false` | HTTPS with a certificate KairoX makes, keeps in `<data_dir>/tls/` and renews itself, when `[http.tls]` is not set. Env `KAIROX_SELF_SIGNED_TLS` |
| `tls_names` | `[]` | More host names or addresses for that certificate; localhost, the host name and the machine's IPv4 addresses are always listed |

### `[http.tls]`

| Key | Meaning |
|---|---|
| `cert_file` | PEM certificate chain |
| `key_file` | PEM private key |

When set, the port serves HTTPS only. Send `SIGHUP` (`systemctl reload
kairox`) after renewing the files. See [TLS](../../security/tls/).

## `[performance]`

| Key | Default | Meaning |
|---|---|---|
| `beast_mode` | `false` | Long queries use every CPU core, one after the other. See [Beast mode](../../guides/beast-mode/) |
| `long_query_wait_secs` | `60` | In beast mode, how long a long query waits for its turn before it gets 503 |

## `[storage]`

| Key | Default | Meaning |
|---|---|---|
| `backend` | `"memory"` | `memory` (development and demos) or `cassandra` |

### `[storage.cassandra]`

| Key | Default | Meaning |
|---|---|---|
| `contact_points` | | List of `host:port` |
| `keyspace` | `"kairox"` | Data keyspace |
| `write_datacenter` | `"dc_write"` | Datacenter for writes (LOCAL_QUORUM) |
| `read_datacenter` | same as write | Datacenter for queries |
| `replication` | `{ <write dc> = 1 }` | Used when KairoX creates the keyspace, e.g. `{ dc_write = 3, dc_read = 3 }` |
| `create_schema` | `true` | Create keyspaces and tables at start |
| `username`, `password` | | Cassandra credentials |
| `concurrency` | `256` | Concurrent requests per node |
| `split_reads` | `false` | Read each series as `split_slices` time slices side by side, then join them in time order. Cassandra reads one partition on one thread, so this helps long ranges over few series. A query can override it with `"split_reads"`. |
| `split_slices` | `4` | Slices per series when split reads are on (at most 64; never under a minute each) |
| `request_timeout_ms` | `12000` | Per-request timeout |
| `security_keyspace` | `"kairos_security"` | Admin password hash and API key records |

### `[storage.cassandra.tls]`

| Key | Meaning |
|---|---|
| `ca_file` | CA that signed the Cassandra node certificates |
| `cert_file`, `key_file` | Client certificate for mutual TLS (optional) |
| `verify_hostname` | Default `true`. Set `false` only if node certificates lack IP SANs. |

## `[wal]`

| Key | Default | Meaning |
|---|---|---|
| `dir` | `<data_dir>/wal` | Log directory; must be a local disk |
| `max_bytes` | `10737418240` (10 GiB) | Disk budget. When full, writes get `503`. |
| `segment_bytes` | `67108864` (64 MiB) | Segment file size |
| `sync` | `"fsync"` | `fsync`: acknowledge after fsync. `os`: acknowledge after the OS write (faster, may lose the last moments on power loss). |
| `replay_points_per_sec` | `0` | Cap on catch-up rate into Cassandra after an outage (0 = no cap) |
| `flush_concurrency` | `8` | WAL chunks written to Cassandra at once. Higher catches up faster if Cassandra has room; acks stay in log order. With `replay_points_per_sec` set, one at a time. |
| `confirm_hold_secs` | `1` | Seconds points stay in the WAL after Cassandra confirmed them, to be written again if it restarts. 1 covers a crash of Cassandra; 10 also [covers a power cut](../../architecture/wal/#when-cassandra-crashes). Senders never wait for it. `0` turns this off. |
| `tail_max_points` | `1000000` | Unflushed points kept in memory so queries include them (0 = off) |

See [Write-ahead log](../../architecture/wal/).

## `[events]`

For the optional [KairoX Events add-on](../../guides/events/).

| Key | Default | Meaning |
|---|---|---|
| `metric` | `true` | Also write each saved event as a point of the metric `events` |

## `[jobs]`

Background jobs: [export, import and backup](../../api/jobs/).

| Key | Default | Meaning |
|---|---|---|
| `dir` | `<data_dir>/jobs` | Job files (exports, uploads, backups). Use a shared volume when several nodes serve the UI. |
| `max_concurrent` | `1` | Jobs running at once; the rest wait |
| `points_per_sec` | `500000` | Points per second each job may read or write (0 = no limit) |
| `retention_days` | `7` | Days finished jobs and their files are kept |
| `run_schedules` | `true` | Start [scheduled jobs](../../api/jobs/#schedules) on this node. With several nodes, leave it on for one only. |
| `run_rollups` | `true` | Run [roll-up tasks](../../api/rollups/) on this node. With several nodes, leave it on for one only. |

## `[security]`

| Key | Default | Meaning |
|---|---|---|
| `access_mode` | `"passwordless"` | `passwordless`, `mixed` or `authenticated`. See [Security model](../../security/overview/). |
| `audit_retention_days` | `365` | Days [audit events](../../security/audit/) are kept in Cassandra. |
| `audit_file_mb` | `64` | Memory backend: size of `audit.jsonl` before it is rotated. |
| `password_min_length` | `12` | Shortest new password (8 to 128). |
| `session_max_hours` | `12` | A web UI sign-in ends this long after it began. |
| `session_idle_minutes` | `0` | Sign out of the web UI after this many idle minutes; 0 never. |
| `signatures.corrections`, `.deletes`, `.settings`, `.accounts`, `.restores` | `false` | Require an [electronic signature](../../security/signatures/) for that kind of action. |
| `login_banner` | `""` | Notice shown on the sign-in page (several lines); empty for none. Also in `GET /api/v1/auth/status`. |
| `login_banner_accept` | `false` | People must tick "I agree" to the notice before signing in. |
| `lockout_failures` | `5` | Lock an account after this many wrong passwords (sign-ins, Basic, signatures); 0 never locks. |
| `lockout_window_minutes` | `15` | Failures older than this are forgotten. |
| `lockout_minutes` | `15` | How long a lock lasts (unlock sooner on Security > Users, or `kairox unlock <name>`). |
| `api_key_max_days` | `0` | New [API keys](../../security/api-keys/) must expire within this many days; 0 no limit. |
| `audit_required` | `false` | Refuse changes (503) while the [audit log](../../security/audit/) cannot record them (`KAIROX_AUDIT_REQUIRED`). Recommended for regulated sites. |
| `trusted_origins` | `[]` | Extra web addresses (`https://name`) whose pages may send changes, for a reverse proxy that does not pass the Host header. |

### Cluster-wide settings

The security policy and `[performance]` apply to every server of a cluster:
`password_min_length`, `session_max_hours`, `session_idle_minutes`,
`login_banner`, `login_banner_accept`, `lockout_failures`,
`lockout_window_minutes`, `lockout_minutes`, `api_key_max_days`,
`audit_required`, every `signatures.*` switch, `beast_mode` and
`long_query_wait_secs`. A change on the Settings
page of any server is saved in the shared security store (Cassandra, with
users, access rules and limits; `security.json` with the memory backend) and
the other servers apply it within about 30 seconds. On the first start after
an upgrade, a server copies its own values (from the Settings page or this
file) into the shared store for keys not saved there yet. Once saved
cluster-wide, a value overrides the file; an environment variable (such as
`KAIROX_AUDIT_REQUIRED`) still wins on its server. Every other setting is
per server.

## `[kafka]`

Optional Kafka / Redpanda tier, off by default. See
[Kafka tier](../../architecture/kafka/).

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `false` | Use the tier |
| `brokers` | `[]` | Bootstrap brokers, `host:port` (`KAIROX_KAFKA_BROKERS`) |
| `topic` | `"kairox-points"` | Topic for write batches |
| `mode` | `"produce"` | `produce` (writes go to the topic, acknowledged after the brokers), `consume` (store the topic's batches), or `both` |
| `consumer_group` | `"kairox"` | Name the committed offsets are kept under |
| `consumer_count` | `1` | Consumers sharing the topic |
| `consumer_index` | `0` | This consumer, `0..consumer_count`; reads partitions `p % consumer_count == consumer_index` (`KAIROX_KAFKA_CONSUMER_INDEX`, a number or a pod name ending in `-N`) |
| `create_topic` | `true` | Create the topic when missing, with `partitions` and `replication_factor` |
| `partitions` | `12` | Partitions of a topic KairoX creates |
| `replication_factor` | `1` | Copies per partition of a topic KairoX creates; use 3 in production |
| `compression` | `"snappy"` | `none`, `snappy` or `gzip` |
| `max_record_bytes` | `900000` | Larger writes are split into several records; keep below the brokers' message limit |
| `fetch_max_bytes` | `8388608` | Most bytes one fetch reads from a partition |
| `fetch_max_wait_ms` | `500` | How long a fetch waits for new records |
| `request_timeout_ms` | `10000` | A write the brokers do not acknowledge in time gets 503 |

### `[kafka.tls]`

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `false` | Encrypt the connection to the brokers (SSL or SASL_SSL listeners) |
| `ca_file` | unset | CA that signed the brokers' certificates (PEM); unset uses the system's trusted CAs |
| `cert_file` | unset | Client certificate (PEM), for brokers that require one (mutual TLS) |
| `key_file` | unset | Its private key (PEM) |

### `[kafka.sasl]`

| Key | Default | Meaning |
|---|---|---|
| `mechanism` | `"none"` | `none`, `plain`, `scram-sha-256` or `scram-sha-512` |
| `username` | unset | Kafka user to sign in as |
| `password` | unset | Its password; better from `KAIROX_KAFKA_SASL_PASSWORD` |

PLAIN sends the password as is: use it only with TLS on (KairoX logs a
warning otherwise). **Settings → Kafka tier → Test connection** connects
with the values on the page and reports what failed.

## Production example

```toml
[node]
role = "all"
data_dir = "/var/lib/kairox"

[http]
listen = "0.0.0.0:8443"

[http.tls]
cert_file = "/etc/kairox/tls/server.pem"
key_file = "/etc/kairox/tls/server.key"

[storage]
backend = "cassandra"

[storage.cassandra]
contact_points = ["cass-1:9042", "cass-2:9042", "cass-3:9042"]
keyspace = "kairox"
write_datacenter = "dc_write"
read_datacenter = "dc_read"
replication = { dc_write = 3, dc_read = 3 }
username = "kairox"
password = "change-me"

[storage.cassandra.tls]
ca_file = "/etc/kairox/tls/cassandra-ca.pem"

[wal]
max_bytes = 53687091200   # 50 GiB
sync = "fsync"

[security]
access_mode = "authenticated"
```
