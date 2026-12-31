---
title: Query data with the REST API
description: "Query time-series data with POST /api/v1/datapoints/query: time ranges, tag filters, group by, aggregators and response format."
---

```http
POST /api/v1/datapoints/query
Content-Type: application/json
```

## Example

```json
{
  "start_relative": { "value": 24, "unit": "hours" },
  "time_zone": "Europe/Berlin",
  "metrics": [
    {
      "name": "boiler.temp",
      "tags": { "site": ["north", "south"], "unit": "b1" },
      "group_by": [{ "name": "tag", "tags": ["site"] }],
      "aggregators": [
        { "name": "avg", "sampling": { "value": 15, "unit": "minutes" }, "align_start_time": true }
      ],
      "limit": 1000,
      "order": "asc"
    }
  ]
}
```

## Time range

Give a start, and optionally an end. Each may be absolute or relative to now.

| Field | Type | Notes |
|---|---|---|
| `start_absolute` | integer | Milliseconds since the epoch |
| `start_relative` | `{ "value": n, "unit": u }` | Now minus the amount |
| `end_absolute` | integer | Default: now |
| `end_relative` | `{ "value": n, "unit": u }` | |
| `time_zone` | string | IANA name, e.g. `Asia/Kolkata`. Used for calendar bucketing. Default UTC. |
| `cache_time` | integer | Seconds a cached read may be reused, as in KairosDB. The points read for each metric are cached under the metric name, the start and end as written (a relative start is the same key later on), the time zone and the tags. A later query with the same key reuses them if they are at most `cache_time` seconds old; aggregators, group by and limits still run fresh. `0` always reads storage and refreshes the entry. Cached points do not see later writes; deletes drop them. Unset: no cache. |
| `split_reads` | boolean | KairoX extension: split reads on or off for this query, overriding the Cassandra `split_reads` setting. The results are the same either way. |

Units: `milliseconds`, `seconds`, `minutes`, `hours`, `days`, `weeks`,
`months`, `years`. Days, weeks, months and years follow the calendar in
`time_zone` (a month is a calendar month, not 30 days).

## Metric fields

| Field | Notes |
|---|---|
| `name` | Required. The metric name. |
| `tags` | Filter. Each tag maps to a string or an array of strings; a series matches when, for every listed tag, its value is one of the given values. |
| `group_by` | Splits results into groups; see [Group by](#group-by). |
| `aggregators` | A chain applied in order. See [Aggregators](../../reference/aggregators/). |
| `across_series` | KairoX extension: run `aggregators` on each series, then combine the series; see [Across series](#across-series) |
| `limit` | Maximum number of points returned per result |
| `order` | `asc` (default) or `desc` |
| `include_quality` | KairoX extension, raw queries only: values come back as `[timestamp, value, quality]` |
| `include_server_time` | KairoX extension, raw queries only: values come back as `[timestamp, value, quality, server_timestamp]`, `null` where the value has none |

Aggregators leave out values with bad quality, as OPC UA aggregates do.
Raw queries return every value, good or not.

## Response

```json
{
  "queries": [
    {
      "sample_size": 2880,
      "results": [
        {
          "name": "boiler.temp",
          "group_by": [
            { "name": "tag", "tags": ["site"], "group": { "site": "north" } },
            { "name": "type", "type": "number" }
          ],
          "tags": { "site": ["north"], "unit": ["b1"] },
          "values": [[1700000000000, 482.9], [1700000900000, 483.4]]
        }
      ]
    }
  ]
}
```

- One entry in `queries` per metric in the request, in order.
- `sample_size` counts the raw points read (after `limit`, as KairosDB does).
- `tags` lists every tag value seen in the result's series.
- A metric that holds several data types gives one result per type, numbers first
  ([data types](../../guides/data-types/#one-metric-several-types)).
- A metric with no matching data returns one result with empty `tags` and
  `values`.

- The response header `Server-Timing: query;dur=412.7` gives the query time in
  milliseconds: reading the points and running the aggregators, without
  writing and sending the answer.

## Visibility of fresh writes

A point is visible as soon as its write is acknowledged: queries merge the
points still waiting in the write-ahead log with what the backend returns.

While Cassandra cannot be reached, a query answers with only the points
still in the log and adds the header `X-KairoX-Partial: storage-unavailable`
(status 200). Clients that need complete data should treat that header as
an incomplete answer and retry later.

That applies only when Cassandra is down (connection refused, no live
hosts or replicas). When Cassandra is reachable but the read fails, the
query fails as usual: `504` when the read timed out (narrow the time range
or the tags, or raise the Cassandra request timeout), `503` when Cassandra
is overloaded, `500` for other errors. There is no partial answer then.

## Group by

`group_by` is a list; each grouper splits the results further.

| Grouper | Example | A point's group |
|---|---|---|
| `tag` | `{"name": "tag", "tags": ["site"]}` | Its series' values of those tags |
| `time` | `{"name": "time", "range_size": {"value": 1, "unit": "hours"}, "group_count": 24}` | `(t - query start) / range_size`, modulo `group_count`: here the hour of the day, counted from the query start |
| `value` | `{"name": "value", "range_size": 10}` | `value / range_size`, truncated toward zero (-19 and 9 fall in groups -1 and 0) |
| `bin` | `{"name": "bin", "bins": [0, 50, 100]}` | How many bins are at or below the value: below 0 is bin 0, 0 to 49.9 bin 1 |

Each result's `group_by` names its group, as in KairosDB:

```json
"group_by": [
  { "name": "value", "range_size": 10, "group": { "group_number": 2 } },
  { "name": "tag", "tags": ["site"], "group": { "site": "plant1" } },
  { "name": "type", "type": "number" }
]
```

Time, value and bin groups come in the order of their first point, inside
each tag group. Aggregators run on each group separately. In `time`, months
and years count as 30 and 365 days.

## Across series

By default the points of all series in a group are pooled, and the
aggregators run on the pool, as in KairosDB. With `across_series`, a KairoX
extension, a query takes two steps: `aggregators` run on **each series** on its
own (horizontal, along time), then the series' values are combined **per time
bucket** (vertical).

```json
{
  "name": "tank.level",
  "aggregators": [{ "name": "avg", "sampling": { "value": 1, "unit": "hours" } }],
  "across_series": { "aggregators": ["min", "max", "avg", "sum"] }
}
```

For three tanks that average 20, 30 and 50 in an hour:

| | `min` | `max` | `avg` | `sum` |
|---|---|---|---|---|
| With `across_series` | 20 | 50 | 33.33 | 100 |
| One query per aggregator, without it (nine readings of 10 to 60) | 10 | 60 | 33.33 | 300 |

`across_series.aggregators` takes any of `avg`, `count`, `max`, `min` and
`sum`. Each group gives one result per aggregator, in the order asked for, with
an extra field:

```json
"across_series": {
  "aggregator": "sum",
  "series": 3,
  "series_count": [[1767261600000, 3], [1767265200000, 2]]
}
```

- `series` is how many series of the group have points in the time range.
- `series_count` is how many had a value in each bucket. A series without one
  is left out of that bucket, not counted as 0.

A query is refused with `400` when `aggregators` has none with a `sampling`
(`least_squares` alone does not count), or when `save_as` is not last. With
`across_series`, `limit` counts combined values, and buckets are stamped with
their start unless `align_end_time` is set.

The [guide](../../guides/across-series/) explains it with diagrams and more
examples.
