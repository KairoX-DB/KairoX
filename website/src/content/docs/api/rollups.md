---
title: Rollups
description: Roll-up tasks run a query on a timer and write the result to another metric, with KairosDB's API.
---

A roll-up task runs a query on a timer and writes the result to another
metric, so you can keep a small hourly or daily copy of your data for
years. Create one on the **Rollups** page of the web UI, or post the same
JSON KairosDB 1.3 takes.

```json
{
  "name": "hourly temperature",
  "execution_interval": {"value": 1, "unit": "hours"},
  "rollups": [{
    "save_as": "plant.temp.1h",
    "query": {
      "start_relative": {"value": 1, "unit": "days"},
      "metrics": [{
        "name": "plant.temp",
        "group_by": [{"name": "tag", "tags": ["site"]}],
        "aggregators": [{"name": "avg", "sampling": {"value": 1, "unit": "hours"}}]
      }]
    }
  }]
}
```

Each metric of a query needs at least one range aggregator (`avg`, `sum`,
`min`, `max`, `count`, `first`, `last`, `dev`, `least_squares`,
`percentile`). Don't add `save_as` yourself; the roll-up adds it.

A metric may also have [`across_series`](../query/#across-series): each series is
aggregated on its own, and the combined values are stored, one series per
aggregator with the tag `across_series` (for example `sum`).

New to roll-ups? Start with the [Roll-ups guide](../../guides/rollups/),
which explains them with an example.

## Endpoints

| Endpoint | Needs | Answer |
|---|---|---|
| `GET /api/v1/rollups` | read | Every task, with its `id` |
| `POST /api/v1/rollups` | admin | `{"id", "name", "attributes": {"url"}}` |
| `GET /api/v1/rollups/{id}` | read | The task, or `404` |
| `PUT /api/v1/rollups/{id}` | admin | Replaces the task; it keeps its id |
| `DELETE /api/v1/rollups/{id}` | admin | `204`; data already written stays |
| `GET /api/v1/rollups/status/{id}` | read | The last run, or `404` before the first |
| `POST /api/v1/rollups/{id}/run` | admin | Runs the task now (KairoX) and answers its status |

A status lists each roll-up of the task:

```json
{"statuses": [{"metric_name": "plant.temp", "save_as": "plant.temp.1h",
  "last_executed": "2026-12-10T13:00:00Z", "last_execution_time": 1796907600000,
  "data_point_count": 24, "execution_length": 12}],
 "next_scheduled": "2026-12-10T14:00:00Z"}
```

A failed roll-up has an `error_message` and is retried from the same place
on the next run.

## How a run works

- Tasks run on the boundaries of their interval (an hourly task at the
  top of every hour, UTC), on the node where `[jobs] run_rollups` is on.
  With several nodes, turn it on for one only.
- The first run reads from the query's start. Later runs read from the
  start of the bucket that was still open at the previous run, so the
  current hour is rewritten until it is complete.
- Results are stamped with the start of their bucket and tagged
  `saved_from` with the source metric, plus any tags you group by.
- The first run starts at the beginning of the bucket that holds the query's
  start, so no value covers only a part of its bucket.
- Points that arrive for a bucket that already closed are not rolled up
  again, unless the task has [`recalculate_late`](#late-values). To redo a task,
  save it again: an edited task starts from its query's start.

## Late values

`"recalculate_late": true` next to `name` calculates a bucket again when points
arrive for it after it closed, or its points are corrected or deleted. The
default is `false`. The [guide](../../guides/rollups/#values-that-arrive-late)
explains it with an example.

- Buckets are calculated again once no point has arrived for them for a minute,
  or after ten minutes. `POST /api/v1/rollups/{id}/run` does it at once.
- Results whose points are gone are deleted.
- After saving a task with it, the first run comes within about 40 seconds
  instead of at the next interval. It starts from the query's start, which also adds
  points that arrived late before. Only turning it off does not start the task again.
- The status gets `"recalculated": {"at": 1796907600000, "values": 168}`: when it
  last happened, and how many values those buckets have.
- Not possible with `limit`, `align_end_time`, a `group_by` other than `tag`, a
  `save_as` that the task also reads or that another task writes from the same
  metric, or a sampling that does not start at the same times every day, week,
  month or year (such as 5 hours or 2 days).
- Aggregators that look at neighbouring points (`twa`, `interpolate`, `diff`,
  `rate`, `sma` and others) also use the points of the bucket before.
- Compressing stored history does not count as a change.

## Differences from KairosDB

- `PUT` keeps the task's id.
- `recalculate_late` is a KairoX extension.
- Status times are RFC 3339, and there is no `executing_host`.
- Tasks are kept in the metadata store under the service `_rollups`.
