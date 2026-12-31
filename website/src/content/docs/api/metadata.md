---
title: Metadata and deletes
description: Metric and tag listings, query/tags, deletes, version and health endpoints.
---

## Metric, tag names and values

```sh
curl localhost:8080/api/v1/metricnames
curl 'localhost:8080/api/v1/metricnames?prefix=boiler.'
curl localhost:8080/api/v1/tagnames
curl localhost:8080/api/v1/tagvalues
```

Each returns `{"results": ["...", "..."]}`.

## Query tags

`POST /api/v1/datapoints/query/tags` takes the same body as a
[query](../../api/query/) and returns the tags of the matching series,
without values. Aggregators and `group_by` are ignored.

```json
{
  "queries": [
    { "results": [{ "name": "boiler.temp", "tags": { "site": ["north", "south"], "unit": ["b1"] }, "values": [] }] }
  ]
}
```

## Delete data points

`POST /api/v1/datapoints/delete` takes a query body and deletes every point
it matches: the metric, the tag filter and the time range. Aggregators,
`group_by` and `limit` are ignored, as in KairosDB. Answers `204`.

```json
{
  "start_absolute": 1700000000000,
  "end_absolute": 1700086400000,
  "metrics": [{ "name": "boiler.temp", "tags": { "unit": "b1" } }]
}
```

## Delete a metric

```sh
curl -X DELETE localhost:8080/api/v1/metric/boiler.temp
```

Removes the metric, all its series and points, and its
[type lock](../../guides/data-types/#lock-a-metric-to-one-type). Answers `204`.

## Metadata store

A small key-value store with KairosDB's metadata API, for notes that
belong with the data: a metric's description, a dashboard's settings. Keys
are grouped by a service and a service key. Values are plain text, up to 1 MiB.

| Endpoint | Needs | Answer |
|---|---|---|
| `GET /api/v1/metadata/{service}` | read | `{"results": [service keys]}`, sorted |
| `GET /api/v1/metadata/{service}/{serviceKey}` | read | `{"results": [keys]}`, sorted; `?startsWith=` filters them |
| `GET /api/v1/metadata/{service}/{serviceKey}/{key}` | read | The value as text, or `404` with `Key not found` |
| `POST /api/v1/metadata/{service}/{serviceKey}/{key}` | write | Body: the value. `204` |
| `DELETE /api/v1/metadata/{service}/{serviceKey}/{key}` | write | `204` |

Services that start with `_` hold KairoX's own records (roll-ups, assets, alert
rules) and need an administrator, also to read.

```sh
curl -X POST --data 'Boiler 1 outlet temperature, °C' \
  http://localhost:8080/api/v1/metadata/docs/boiler.temp/description
curl http://localhost:8080/api/v1/metadata/docs/boiler.temp/description
```

Services whose name starts with `_` hold KairoX's own records (rollups use
`_rollups`); changing them needs the admin. KairosDB lists a service key
once per key under it; KairoX lists each service key once.

## Features

`GET /api/v1/features` lists the aggregators and groupers with their
parameters, in KairosDB's layout, so query builders written for KairosDB
can draw their forms. `GET /api/v1/features/aggregators` and
`GET /api/v1/features/group_by` return one list.

## Version

```sh
curl localhost:8080/api/v1/version
# {"version":"KairoX <version>"}
```

## Health

- `GET /api/v1/health/check` answers `204` when the node can reach its
  storage backend and `503` when it cannot. Use it for load balancer and
  Kubernetes probes.
- `GET /api/v1/health/status` returns a JSON object with details about the
  node and its backend.

Both work without credentials in every access mode.
