---
title: Annotations
description: Notes on a moment or a time span, on one metric or on every metric, shown on the Explorer chart.
---

An annotation is a note on a moment or a time span: "pump P3 replaced",
"batch 42 started", "plant shut down for inspection". It belongs to one
metric, or to every metric when you leave `metric` out, and can name the
series it is about with `tags`. The Explorer draws annotations on its
chart (a dashed line, or a shaded band for a span) and has a **Note**
button to add one.

For what machines and operators report by themselves, see
[events on a chart](../../guides/events/#events-on-a-chart).

## Add one

Needs write access.

```sh
curl -X POST http://localhost:8080/api/v1/annotations -H 'content-type: application/json' -d '{
  "metric": "flow", "start": 1700000000000, "end": 1700003600000,
  "text": "pump P3 replaced", "labels": ["maintenance"], "tags": { "pump": "P3" }
}'
```

| Field | | |
|---|---|---|
| `metric` | optional | The annotated metric; leave out for every metric |
| `start` | required | Milliseconds since the epoch |
| `end` | optional | End of a span, at most 31 days after `start` |
| `text` | required | 1 to 4,096 bytes |
| `labels` | optional | Up to 32 labels to filter on, e.g. `maintenance` |
| `tags` | optional | The series it is about; leave out for every series |

The answer (`201`) is the stored annotation with its `id`, who added it
(`by`: `admin`, `api_key:<id>` or `anonymous`) and when (`created`).

## Find them

`POST /api/v1/annotations/query` returns the annotations that overlap a
time range, by start time:

```json
{ "metrics": ["flow"], "start_absolute": 1700000000000, "end_absolute": 1700086400000,
  "labels": ["maintenance"], "tags": { "pump": "P3" } }
```

Annotations on every metric are always included. With `labels`, only
annotations carrying all of them come back; with `tags`, annotations about
other series are left out (annotations without tags always match).

## Delete one

```sh
curl -X DELETE 'http://localhost:8080/api/v1/annotations/1700000000000-9f2c41d07a3b5e18?metric=flow'
```

Leave out `metric` for an annotation on every metric. Needs write access.

Annotations are stored as points of the hidden metric
`_kairox.annotations`, so they work on every storage backend and are
backed up and exported like other data.
