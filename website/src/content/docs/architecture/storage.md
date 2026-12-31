---
title: Time-series storage on Cassandra
description: "How KairoX stores time series in Cassandra 5: storage traits, schema, tag index, compressed blocks and the in-memory backend."
---

## Storage traits

All storage access goes through four async traits in `kairox-storage`:

| Trait | Responsibility |
|---|---|
| `SeriesIndex` | Series lookup and the tag index |
| `PointStore` | Writing, scanning and deleting points |
| `MetaStore` | Health, status, leases and storage layout |
| `ServiceKeyStore` | State of services, such as roll-up tasks (the metadata API) |

Every backend must pass the shared conformance suite
(`kairox_storage::conformance::run_all`), which defines "done" for a backend.
Ingest, query and UI code never mention Cassandra, so a Postgres backend can
follow in V2.

## Cassandra schema

| Table | Purpose |
|---|---|
| `series` | One row per series: metric name and tags |
| `tag_index` | Tag name and value to series, as roaring bitmaps |
| `series_rows` | Which time rows exist for a series |
| `points` | One row per point, partitioned in rows of three weeks per series |
| `point_blocks` | One compressed (Gorilla) block per series and hour, in the same partitions |
| `deleted_metrics` | One row with the metrics deleted last, so that every server writes their index entries again |
| `string_index` | Metric names, tag names and tag values for listings |
| `metadata` | The KairosDB metadata store: service, service key, key, value |
| `jobs` | Background job records (export, import, backup), one JSON document per job |

A series ID is the XXH3-64 hash of the metric name and tags.

## Compressed point blocks

New points are always written as rows. The **Compress history** job
(Jobs page, job type `pack_blocks`) later packs each finished hour of a
series into one block: timestamps and longs as delta-of-delta, doubles as
Gorilla XOR, quality codes and server timestamps only when present. Every
value comes back bit for bit (NaN and infinities included). Queries read
blocks and rows together, a row winning for the same timestamp, so writing
into a packed hour simply overrides it, and data never packed reads as
before. Text and boolean values stay rows.

On a sample of 1 Hz sensor data the disk use dropped about 12 times (from
7.9 to 0.67 bytes a point after Cassandra's own compression). Run a dry
run first to see the saving for your data. New installations pack new hours
[once a day](../../api/jobs/#compress-new-history-every-day) by themselves; on
an upgraded server you turn that on. Details and the safety argument (concurrent
writes and deletes) are in ADR 0019.

Compressed hours are also much faster to read. A query whose first
aggregator has a sampling (`avg` per day, say) is folded while it is read,
hour by hour, so four years of readings need memory for a few
weeks of them. Points still stored as rows go through the same path, but
Cassandra hands rows out far more slowly than blocks. Numbers are in the
[79 million readings report](../../benchmarks/long-range/).

After you pack a large amount of old history, the replaced rows stay on disk until
Cassandra compacts its files, and reading that history stays slow until then. In
the report's test, a query over 79 million readings took 26 s before the compaction
and 1.6 s after. To compact right away, on each server:

```sh
docker exec kairox-cassandra-1 nodetool flush kairox
docker exec kairox-cassandra-1 nodetool compact kairox
```

It needs free disk space about as large as the stored data, and keeps the disk busy
while it runs.

[Beast mode](../../guides/beast-mode/) unpacks on every core instead of one.
Queries that pool several series in one group, split points by time, value
or bin, set a `limit` without `across_series` or ask for `cache_time` still
collect their points first.

The schema is new, so KairoX does not run on a KairosDB keyspace. An
[import job](../../api/jobs/#import-from-kairosdb) copies the data over.

## In-memory backend

For development and demos: points live in memory and persist through the
same binary WAL, so a restart replays them. It is not meant for production
volumes.

## Data model

| Concept | Notes |
|---|---|
| Metric | A name such as `boiler.temp` |
| Tags | At least one `name=value` pair, at most 256 |
| Series | Metric + full tag set |
| Value | Number (long or double), string, bool or array of numbers. The first byte of each stored value names its type, so no table changes when a type is added ([data types](../../guides/data-types/)) |
| Quality | An OPC UA-style quality code per value is planned (type exists today) |
| Timestamps | Milliseconds since the epoch. Separate source and server timestamps come in phase 2. |
