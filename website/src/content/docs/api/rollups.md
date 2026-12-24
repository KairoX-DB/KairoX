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
- Points that arrive for a bucket that already closed are not rolled up
  again. To redo a task, save it again: an edited task starts from its
  query's start.

## Differences from KairosDB

- `PUT` keeps the task's id.
- Status times are RFC 3339, and there is no `executing_host`.
- Tasks are kept in the metadata store under the service `_rollups`.
