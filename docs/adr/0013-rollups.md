# 0013. Rollups

- Status: Accepted
- Date: 2026-12-10

## Context

KairosDB 1.3 has roll-up tasks: a query run on a timer whose result is
written to another metric. Plants use them to keep years of hourly or daily
summaries cheaply while raw data expires sooner. Clients and scripts written
for KairosDB post the same task JSON to `/api/v1/rollups`.

## Decision

- **Same API as KairosDB.** `/api/v1/rollups` (list, create, get, update,
  delete) and `/api/v1/rollups/status/{id}` take and return KairosDB's JSON
  and error texts. KairoX adds `POST /api/v1/rollups/{id}/run` to run a task
  now. Changes need the admin; reading needs read access.
- **Stored in the metadata store.** Tasks and their last status are records
  of the metadata service `_rollups` (`<keyspace>.metadata` in Cassandra),
  so every node sees the same tasks. Services starting with `_` can only be
  changed by the admin through the metadata API.
- **One node runs them.** `[jobs] run_rollups` (default true) starts a timer
  that checks every 10 seconds and runs each task on the boundaries of its
  interval, counted from the epoch. With several nodes, set it on one only,
  as for `run_schedules` (ADR 0012).
- **Each run rewrites the bucket that was still open.** A run reads from the
  start of the bucket that was open at the previous run (the query's own
  start on the first run) up to now, and writes with a `save_as` aggregator
  (with KairosDB's `saved_from` tag). Range aggregators are stamped with the
  bucket start (unless they ask for the bucket end), so a rewrite lands on
  the same timestamps instead of adding points. A failed run is retried from
  the same place.

## Consequences

- Points that arrive for a bucket that already closed are not rolled up
  again, unless the task asks for it (ADR 0025); re-run by editing the task,
  which starts it from its query's start.
- Unlike KairosDB 1.3, `PUT` keeps the task id (KairosDB answers with the
  old id but stores the task under a new one).
- Status times are RFC 3339 instead of KairosDB's locale format, and the
  status has no `executing_host`.
