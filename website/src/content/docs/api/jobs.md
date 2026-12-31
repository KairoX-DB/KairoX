---
title: Export, import and backup
description: Background jobs that export data to JSON lines, CSV or Parquet, import files, and back up the security setup.
---

Exports, imports and configuration backups run as background jobs. Start
one from the **Jobs** page of the web UI or over the API, leave, and come
back later. Jobs run one at a time at low priority (see
[`[jobs]`](../../reference/configuration/#jobs)) so ingestion and queries
are not slowed. Finished files can be downloaded for 7 days, then the job
and its files are deleted.

| Endpoint | Needs | |
|---|---|---|
| `GET /api/v1/jobs` | read | Your jobs, newest first. The admin sees every job. |
| `POST /api/v1/jobs` | read; backup: admin | Start an export or a configuration backup |
| `POST /api/v1/jobs/import` | write | Upload a file and import it |
| `GET /api/v1/jobs/{id}` | read | One job, with progress |
| `POST /api/v1/jobs/{id}/cancel` | read | Stop a queued or running job |
| `DELETE /api/v1/jobs/{id}` | read | Delete the job and its files |
| `GET /api/v1/jobs/{id}/files/{name}` | read | Download a file |
| `GET /api/v1/schedules` | admin | Repeating exports and backups |
| `POST /api/v1/schedules` | admin | Create a schedule |
| `DELETE /api/v1/schedules/{id}` | admin | Delete a schedule (the jobs it started stay) |
| `POST /api/v1/schedules/{id}/run` | admin | Start its job now |
| `POST /api/v1/config/restore` | admin | Preview or apply a configuration backup |

A job belongs to whoever started it (the admin or an API key); others get
`404` for it.

## Export

```sh
curl -X POST http://localhost:8080/api/v1/jobs -H 'Content-Type: application/json' -d '{
  "type": "export",
  "metrics": ["boiler.*", "line1.speed"],
  "tags": {"site": ["plant1"]},
  "start": 1765324800000,
  "end": 1765411200000,
  "format": "jsonl",
  "compression": "zstd"
}'
```

| Field | Default | |
|---|---|---|
| `metrics` | required, unless `events` is given | Names, or patterns with `*` |
| `events` | none | Streams of [events and alarms](../../guides/events/), or patterns with `*`. Needs the KairoX Events add-on |
| `tags` | all series | Each tag maps to the accepted values |
| `start`, `end` | `end`: now | Milliseconds since the epoch, inclusive |
| `format` | `jsonl` | `jsonl`, `csv` or `parquet` |
| `compression` | `zstd` | `zstd`, `gzip` or `none` (Parquet always compresses inside) |

The answer is the job (`202`). Poll `GET /api/v1/jobs/{id}` until `status`
is `succeeded`, then download the files it lists:

- `data.jsonl.zst` (or `.csv`, `.parquet`, ...): the data.
- `events.jsonl.zst`, when `events` was given: one event or alarm step per
  line. It is JSON lines in every format.
- `manifest.json`: KairoX version, time range, points per metric, metric
  and stream names that were not found, and the SHA-256 of each file.

| Format | Layout |
|---|---|
| `jsonl` | One `{"name", "tags", "datapoints"}` object per line, KairosDB's own export layout. Values with a quality other than good carry it as a third element. KairosDB can import it. |
| `csv` | `metric,timestamp,value,quality,tags`; `tags` is a JSON object. Whole doubles keep a `.0` so longs and doubles survive a round trip. |
| `parquet` | Columns `metric`, `tags` (JSON), `timestamp` (ms, UTC), `value` (double), `value_long` (the exact value of long points, else null), `quality`. |

## Import

The request body is the file, sent as is:

```sh
curl -X POST --data-binary @data.jsonl.zst \
  'http://localhost:8080/api/v1/jobs/import?dry_run=true&file_name=data.jsonl.zst'
```

| Parameter | Default | |
|---|---|---|
| `format` | `auto` | `auto`, `jsonl`, `json` (a KairosDB write body), `csv`, `parquet` |
| `dry_run` | `false` | Check every record and count points, write nothing |
| `file_name` | | Shown on the job |

KairoX reads its own exports, KairosDB export files and write bodies, CSV
with at least the columns `metric`, `timestamp` and `value`, and Parquet,
plain or compressed with gzip or zstd. Lines with a `stream` and a `time` are
events and go to the KairoX Events add-on. Every other record goes through the same
checks as [`POST /api/v1/datapoints`](../write/). A point with the same
series and timestamp replaces the stored one.

Invalid records are skipped. The job's `summary` gives the points written,
the number of rejected records and the first 20 errors with their line or
row. Run a dry run first to see them without writing anything.

## Import from KairosDB

Moving from KairosDB 1.x on Cassandra? An `import_kairosdb` job reads its
keyspace directly, series by series, and writes every point through
KairoX's normal write path. Needs the Cassandra backend and admin access.

```sh
curl -u admin:… -X POST http://localhost:8080/api/v1/jobs -H 'content-type: application/json' -d '{
  "type": "import_kairosdb",
  "keyspace": "kairosdb",
  "metric_prefix": "plant1.",
  "dry_run": true
}'
```

| Field | Default | |
|---|---|---|
| `keyspace` | `kairosdb` | KairosDB's keyspace |
| `contact_points` | KairoX's cluster | `host:port` of the KairosDB cluster, if it is another one. KairoX's Cassandra credentials and TLS are used |
| `metrics` | every metric | Metric names to copy |
| `metric_prefix` | | Only metrics starting with this |
| `start`, `end` | everything | Time range in ms, inclusive |
| `rename_prefix` | | Put in front of every name, e.g. `old.`, to keep the copy apart |
| `dry_run` | `false` | Read and count, write nothing |

It reads KairosDB 1.3's index tables (`row_key_time_index`, `row_keys`)
and, for data written before KairosDB 1.2, `row_key_index`. Long, double
and legacy values are copied; other data types (strings, complex) are
skipped and listed in the job's `summary`, with the points written and any
values that could not be read.

KairosDB can keep running during the import. Points it receives after a
series was read are not copied: switch writers to KairoX first, or import
the last hours again with `start`. Importing twice overwrites, never
duplicates. On the test server every one of 907,000 points read back
identical to what KairoX stored from the same data.

## Configuration and security backup

An admin can save every security record (the admin password hash, API key
hashes, and later users and ACL rules) and the config file in one
encrypted file:

```sh
curl -u admin -X POST http://localhost:8080/api/v1/jobs \
  -H 'Content-Type: application/json' \
  -d '{"type": "config_backup", "passphrase": "a long passphrase", "include_config": true}'
```

The file (`kairox-config-<time>.kxbackup`) is encrypted with AES-256-GCM
under a key derived from the passphrase with Argon2id. The passphrase must
be at least 12 characters. KairoX never stores it, so a lost passphrase
means the file cannot be restored. The config file may contain the
Cassandra password. Leave `include_config` off if you do not want it in
the backup.

To restore, send the file (base64) and the passphrase. Without `confirm`
the answer is only a preview: which record keys would be added, changed or
removed. With `"confirm": "RESTORE"` the records are replaced, and records
missing from the backup are deleted:

```sh
curl -u admin -X POST http://localhost:8080/api/v1/config/restore \
  -H 'Content-Type: application/json' \
  -d "{\"file\": \"$(base64 -w0 kairox-config.kxbackup)\", \"passphrase\": \"a long passphrase\", \"confirm\": \"RESTORE\"}"
```

The config file is returned in the preview for you to copy into place;
KairoX does not overwrite it.

## Database snapshots

An admin can copy all stored data (points, compressed blocks, series,
tags, metadata such as roll-ups and assets) into one file, from **Jobs >
Database snapshots** or over the API. KairoX keeps accepting writes
meanwhile; everything stored before the snapshot started is in it.

```sh
curl -u admin -X POST http://localhost:8080/api/v1/jobs \
  -H 'Content-Type: application/json' -d '{"type": "db_snapshot", "keep_days": 30}'
```

The file, `kairox-db-<time>.kxsnap` (zstd-compressed JSON lines, one per
stored row), is kept with the other job files: on the node's disk or in
the job storage (S3, Azure Blob, GCS or a mounted directory). It stays for
`keep_days` (default 30; 0 keeps it until you delete the job). Users,
passwords and API keys are not in it: save them with the configuration
backup. The snapshot is not encrypted, so keep the job storage private.

To restore, name the snapshot job. Check the file first with a dry run;
a real restore needs `"confirm": "RESTORE"`:

```sh
curl -u admin -X POST http://localhost:8080/api/v1/jobs \
  -H 'Content-Type: application/json' \
  -d '{"type": "db_restore", "snapshot": "<job id>", "mode": "merge", "confirm": "RESTORE"}'
```

| `mode` | |
|---|---|
| `merge` (default) | Every row in the snapshot is written back; data written since stays |
| `replace` | All data tables are emptied first, so the data is exactly the snapshot |

The file is read completely before anything is written, and a damaged or
incomplete file is refused. A restore interrupted by a restart fails
instead of starting over; check the data and run it again. After a
`replace` on a cluster, restart the other KairoX nodes (they cache which
series exist for up to 5 minutes). This works with the one KairoX and one
Cassandra per server layout, with no extra container; see ADR 0019 for why
it is a CQL-level copy rather than `nodetool snapshot`.

### Snapshots in a cluster

Without job storage (`[jobs] storage`), a snapshot file (or any job file)
stays on the disk of the server that took it. Every server lists it (job
records are shared, and picked up within about 30 seconds) and can download
or restore it: the server you use fetches the file from the one that holds
it over the cluster port (the authenticated, mutual-TLS gRPC API), in
chunks with the size and a SHA-256 checksum checked, and streams it to the
browser or copies it for the restore. Your rights are checked by the server
you use, as for a local file. The job's `node` field and the Snapshots page
show where the file lives. If that server is down, the download answers
`503` and the restore fails, both naming the server; start it again, or keep
job files in shared storage (S3, Azure or Google Cloud Storage) so they do
not depend on one server.

### Restore a snapshot from another installation

On a fresh install (or any other), upload the `.kxsnap` file on **Jobs >
Database snapshots > Upload**, or over the API (admin):

```bash
curl -u admin:... -X POST -H 'Content-Type: application/octet-stream' \
  --data-binary @kairox-db-1765700000000.kxsnap \
  'https://kairox:8080/api/v1/jobs/snapshots/upload?file_name=plant1.kxsnap&keep_days=30'
```

A file that is not a KairoX snapshot is refused at once (400). The upload
becomes a `db_snapshot` job that reads the whole file and checks every
table's row count; only when it succeeds is the snapshot listed and can be
restored as above. Files larger than **Settings > Background jobs > Largest
snapshot upload** (`jobs.snapshot_upload_max_gb`, default 50 GB) are
refused with 413.

## Compress stored history

An admin can pack finished hours of stored points into compressed blocks
(Cassandra backend; see [Storage](../../architecture/storage/)). Queries
return exactly the same points before, during and after. Start with a dry
run, which measures the saving and changes nothing:

```sh
curl -u admin -X POST http://localhost:8080/api/v1/jobs \
  -H 'Content-Type: application/json' \
  -d '{"type": "pack_blocks", "metrics": ["boiler.*"], "min_age_hours": 24, "dry_run": true}'
```

| Field | Default | |
|---|---|---|
| `metrics` | every metric | Metric names or `*` patterns |
| `min_age_hours` | 24 | Only hours that ended at least this long ago (1 to 8760) |
| `dry_run` | false | Count and measure, write nothing |

The summary lists the series, hours and points packed, `row_bytes` and
`block_bytes` (the stored size before and after) and the `ratio`. Text and
boolean points stay rows (`kept_rows`). The job can be cancelled at any
time; only one runs in the cluster at once.

### Compress new history every day

The switch **Compress new history every day** at the top of
**Jobs → Compress history** packs new hours by itself, once a day, for every
metric. The page shows the next and the last run.

![The Compress history page: the switch is on, with the time of the next run below it.](../../../assets/daily-compression/switch.png)

- **New installations** start with it on. The first run is 24 hours after the
  installation.
- **Upgraded servers** keep what they had. If nobody made such a schedule, it
  is off until you click the switch.
- **In a cluster** one switch counts for all servers, and the job runs on one
  of them.

*Example:* a reading from Monday 10:20 belongs to the hour 10:00 to 11:00.
That hour is packed by the first run after Tuesday 11:00.

The **Overview** page shows **Daily compression on**. Administrators also see
when it is off or when the last run failed, and get to the switch with a click.
`/metrics` has [`kairox_daily_compression`](../monitoring/).

![The Overview page with the Daily compression on label next to its title.](../../../assets/daily-compression/overview.png)

Behind the switch is an ordinary [schedule](#schedules) with the job
`{"type": "pack_blocks", "min_age_hours": 24}`. If you delete it, KairoX does
not make it again; the switch does.

## Schedules

An admin can repeat a backup or an export every N hours, from the
**Schedules** card on the Jobs page or over the API:

```sh
curl -u admin -X POST http://localhost:8080/api/v1/schedules \
  -H 'Content-Type: application/json' -d '{
  "name": "daily export",
  "every_hours": 24,
  "first_run": 1765411200000,
  "job": {"type": "export", "metrics": ["boiler.*"], "lookback_hours": 24, "format": "parquet"}
}'
```

| Field | | |
|---|---|---|
| `every_hours` | required | 1 to 8760 |
| `first_run` | one interval from now | Milliseconds since the epoch |
| `job` | required | `{"type": "export", ...}` with `lookback_hours` (each run exports the hours before it) instead of `start`/`end`, `{"type": "config_backup", "passphrase": ...}`, `{"type": "db_snapshot", "keep_days": 30}` or `{"type": "pack_blocks", "min_age_hours": 24}` |

To pause a schedule without deleting it, use the switch in its row, or:

```sh
curl -u admin -X PATCH http://localhost:8080/api/v1/schedules/<id> \
  -H 'Content-Type: application/json' -d '{"enabled": false}'
```

`{"enabled": true}` resumes it. Runs missed while it was paused are skipped.

Each run starts an ordinary job, owned by whoever made the schedule, that shows up in the
job list and expires like any other. A run missed while KairoX was stopped
is skipped, not caught up. A backup schedule needs its passphrase at every
run, so KairoX keeps it with the security records (next to the password
hashes, never in the job table and never returned by the API); anyone who
can read those records can read it. Deleting the schedule deletes the
passphrase.

## Not yet

Encrypted exports are planned.
