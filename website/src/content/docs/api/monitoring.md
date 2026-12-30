---
title: Monitor KairoX with Prometheus
description: Prometheus metrics, health checks, query slots and clock drift warnings.
---

## Health

| Endpoint | Answer |
|---|---|
| `GET /api/v1/health/check` | 204 when storage accepts reads and writes, else 503 |
| `GET /api/v1/health/status` | JSON list of status lines, including the WAL backlog |

Both work without credentials in every access mode.

## Load history (KairoX extension)

`GET /api/v1/stats?range=1h` feeds the web UI's Overview page. Every 10 seconds the node records its ingest rate
(points per second), query rate, mean query time and the host's CPU and memory use. It keeps 7 days in memory, so the
history starts again when the node restarts. `range` is `15m`, `1h`, `6h`, `24h` or `7d` (any number of `m`, `h` or
`d`, up to 7 days); the history comes back averaged into at most 120 buckets.

```json
{
  "interval_secs": 10,
  "host": { "cpus": 8, "usable_cpus": 4, "cpu": 12.5, "memory_used": 3000000000, "memory_total": 8000000000,
            "disk_used": 17000000000, "disk_total": 28000000000, "uptime_secs": 86400 },
  "samples": [{ "t": 1796918400000, "ingest": 1200.0, "queries": 0.5, "latency_ms": 40.0, "cpu": 12.5, "memory": 37.5 }]
}
```

`usable_cpus` is how many cores KairoX may use, counted when it starts. It is
lower than `cpus` in a container with a CPU limit.

`disk_*` is the disk that holds the data directory. It needs read access, like the data API.

## Alerts in the app (KairoX extension)

The **Monitor** page shows alerts on the readings above: disk, memory and
CPU use, the WAL backlog, whether Cassandra accepts writes, and, in a
cluster, servers that are no longer heard from. The menu shows a red count
while any alert fires and a grey one while all are acknowledged. Alerts are
shown in the app only; there is no email or webhook.

Built-in rules (an administrator can change them on the Monitor page):

| Rule | Fires when | For | Severity |
|---|---|---|---|
| Disk almost full | data disk above 85% | 1 min | warning |
| Disk full | data disk above 95% | at once | critical |
| Memory almost used up | memory above 90% | 5 min | warning |
| CPU busy | CPU above 90% | 10 min | warning |
| Data waiting to be stored | more than 1,000,000 WAL records | 2 min | warning |
| Database unreachable | Cassandra does not accept writes | 30 s | critical |
| Server down | a cluster member is not heard from | 30 s | critical |

An alert is **firing** until someone **acknowledges** it with a note (this
is recorded in the audit log as `alert.acknowledge`), and **resolved** when
the reading is back under the limit. Resolved alerts are kept for 90 days
(at most 1,000). In a cluster only the server holding the coordinator lease
checks the rules, using every member's readings, so each alert appears once.

```sh
curl -u admin:"$PW" localhost:8080/api/v1/alerts                  # unresolved, with counts
curl -u admin:"$PW" "localhost:8080/api/v1/alerts?state=history&limit=50"
curl -u admin:"$PW" -X POST localhost:8080/api/v1/alerts/$ID/acknowledge \
  -H 'content-type: application/json' -d '{"note": "disk being extended"}'
curl -u admin:"$PW" localhost:8080/api/v1/alerts/rules            # PUT {rules: [...]} to change
```

Every alert carries `updated` and the list of its state changes
(`events`), and `GET /api/v1/alerts?state=all&since=<ms>` returns what
changed after a time, so an external tool can poll for new transitions.

## Prometheus metrics

`GET /metrics` returns the Prometheus text format. It needs read access:
in `authenticated` mode give Prometheus an API key with read permission.

```yaml
scrape_configs:
  - job_name: kairox
    authorization:
      credentials: kx_your_read_key
    static_configs:
      - targets: ["kairox-1:8080"]
```

| Metric | Type | Meaning |
|---|---|---|
| `kairox_write_requests_total` | counter | `POST /api/v1/datapoints` requests |
| `kairox_write_rejected_total` | counter | Writes rejected as invalid (400) |
| `kairox_write_unavailable_total` | counter | Writes refused because the WAL is full (503) |
| `kairox_points_received_total` | counter | Points accepted |
| `kairox_queries_total` | counter | Queries run |
| `kairox_query_errors_total` | counter | Queries that failed |
| `kairox_queries_rejected_total` | counter | Queries refused because every query slot was busy (503) |
| `kairox_queries_in_flight` | gauge | Queries running now |
| `kairox_beast_mode` | gauge | 1 while [beast mode](../../guides/beast-mode/) is on |
| `kairox_long_queries_waiting` | gauge | Long queries waiting for their turn in beast mode |
| `kairox_daily_compression` | gauge | 1 while [stored history is compressed every day](../jobs/#compress-new-history-every-day) (Cassandra backend) |
| `kairox_daily_compression_failed` | gauge | 1 when the last daily compression failed |
| `kairox_query_seconds_total` | counter | Time spent running queries |
| `kairox_query_cache_hits_total` | counter | Metric reads answered from the query cache (`cache_time`) |
| `kairox_query_cache_misses_total` | counter | Metric reads with `cache_time` that read storage |
| `kairox_query_cache_points` | gauge | Points held in the query cache |
| `kairox_future_points_total` | counter | Points timestamped further ahead than `max_clock_drift_secs` |
| `kairox_max_future_seconds` | gauge | Largest lead over the server clock seen |
| `kairox_wal_backlog_records` | gauge | WAL records not yet written to Cassandra |
| `kairox_wal_bytes` | gauge | WAL size on disk |
| `kairox_wal_kept_bytes` | gauge | WAL bytes kept for a while after Cassandra confirmed them |
| `kairox_wal_rewritten_records_total` | counter | WAL records written again because a Cassandra node restarted |
| `kairox_backend_up` | gauge | 1 when Cassandra accepts writes |
| `kairox_flushed_points_total` | counter | Points written from the WAL to Cassandra |
| `kairox_dead_letter_records_total` | counter | WAL records set aside because Cassandra kept rejecting them |

Alerts worth having: `kairox_backend_up == 0`, a growing
`kairox_wal_backlog_records`, any increase in
`kairox_dead_letter_records_total` or `kairox_queries_rejected_total`.

## Queries never hold up writes

Writes, queries and the web UI share port 8080 by default. Queries run in
a fixed number of slots (`max_concurrent_queries`, default 2 × CPUs). When
every slot is busy, a query waits up to `query_queue_timeout_secs` and then
gets 503 with a message to retry. Writes do not use slots, so a burst of
heavy dashboard queries cannot slow ingestion down.

With [beast mode](../../guides/beast-mode/) on, long queries give their slot
back and wait in a line of their own, so they cannot fill the slots.

To keep the web UI and the login and API key endpoints off the data port,
set `admin_listen`, for example to `127.0.0.1:8081`. Port 8080 then serves
only the data API and `/metrics`.

## Running queries and kill query (KairoX extension)

An administrator can list the queries running on a node and stop one.

```
GET /api/v1/queries
{"queries": [{"id": 7, "kind": "query", "metrics": ["energy.meter.voltage"],
              "principal": "api_key:3f2a", "started": 1796918400000}]}

DELETE /api/v1/queries/7     → 204; the query's client gets 409 "query cancelled"
```

`kind` is `query`, `query_tags` or `delete`. Cancelling stops the query's
storage reads at once. A client that disconnects cancels its query the same
way. Ids count up from 1 on each node and restart when it restarts.

A query reads at most 16 of its metrics at once, so one very large query
cannot flood the storage.

## Clock drift

A sender whose clock runs ahead writes points that queries for "now" miss.
KairoX stores such points but counts them in `kairox_future_points_total`
and logs a warning, at most once a minute, naming the metric and how far
ahead it is. The threshold is `max_clock_drift_secs` (default 300).
