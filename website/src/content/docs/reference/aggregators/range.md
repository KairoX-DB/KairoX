---
title: "Range aggregators"
description: "avg, sum, count, min, max, first, last, dev, percentile and least_squares, with worked examples."
---

Range aggregators cut a series into buckets of width `sampling` and reduce each bucket to one value (two for `least_squares`). Empty buckets give no output.

## Parameters

All range aggregators take these parameters:

| Parameter | Required | Meaning |
|---|---|---|
| `sampling` | no | Bucket width, such as `{"value": 5, "unit": "minutes"}`. Default 1 millisecond: only points with the same timestamp are merged |
| `align_start_time` | no | `true` stamps each result with its bucket's start |
| `align_end_time` | no | `true` stamps each result with its bucket's end |
| `align_sampling` | no | Accepted for KairosDB clients; buckets are always aligned to the query start's day, week, month or year |
| `time_zone` | no | Time zone for day, week, month and year buckets; default the query's `time_zone`, else UTC |

### Bucketing rules

These match KairosDB 1.3.0 and are checked by the golden tests:

- Buckets are counted from the **start of the query start's** day (for sampling up to days), week (Monday), month or year, in the bucket time zone, whether or not `align_sampling` is set.
- `days`, `weeks`, `months` and `years` are calendar units: a month bucket runs from the first of one month to the first of the next, and days follow daylight-saving changes.
- Without `align_start_time` or `align_end_time`, each output point carries the timestamp of the bucket's first point (`last`: the bucket's last point).
- Empty buckets produce no output. Use [`gaps`](../special/#gaps) to show them.

:::note[How these examples were made]
Every result on this page was produced by a KairoX server from the sample data below, and the same query was sent to KairosDB 1.3.0 for comparison. KairoX prints whole doubles as `11.0` where KairosDB prints `11`; JSON readers see the same number.
:::

### Several series

The examples below read one series. When a query matches several, the readings
of all of them share the buckets: `min` is the lowest reading of any series and
`sum` adds up every reading. Use [group by](../../../api/query/#group-by) to keep series
apart, or [`across_series`](../../../guides/across-series/) to reduce each series first and
then combine them.

## Sample data

`docs.example.temp` (tag `site=plant1`):

| Time (UTC) | Value |
|---|---|
| 00:00 | 10 |
| 00:01 | 12 |
| 00:02 | 11 |
| 00:05 | 15 |
| 00:07 | 13 |
| 00:10 | 20 |
| 00:11 | 18 |

With `"sampling": {"value": 5, "unit": "minutes"}` and the query starting at 00:00, the buckets are 00:00 to 00:05, 00:05 to 00:10 and 00:10 to 00:15 (each includes its start and excludes its end). The first bucket holds 10, 12 and 11, the second 15 and 13, the third 20 and 18.

## avg

Mean of the values in each bucket.

Parameters: the [common parameters](#parameters).

**Query** (docs.example.temp, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "avg", "sampling": {"value": 5, "unit": "minutes"}}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:00 | 11.0 |
| 00:05 | 14.0 |
| 00:10 | 19.0 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225600000, 11.0], [1767225900000, 14.0], [1767226200000, 19.0]]
```

(10 + 12 + 11) / 3 = 11, (15 + 13) / 2 = 14, (20 + 18) / 2 = 19. Each output point carries the timestamp of its bucket's first point.

_KairosDB 1.3.0 returns the same values for this query._
## sum

Sum of the values in each bucket.

Parameters: the [common parameters](#parameters).

**Query** (docs.example.temp, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "sum", "sampling": {"value": 5, "unit": "minutes"}}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:00 | 33.0 |
| 00:05 | 28.0 |
| 00:10 | 38.0 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225600000, 33.0], [1767225900000, 28.0], [1767226200000, 38.0]]
```

10 + 12 + 11 = 33, 15 + 13 = 28, 20 + 18 = 38.

_KairosDB 1.3.0 returns the same values for this query._
## count

Number of points in each bucket. The result is a long.

Parameters: the [common parameters](#parameters).

**Query** (docs.example.temp, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "count", "sampling": {"value": 5, "unit": "minutes"}}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:00 | 3 |
| 00:05 | 2 |
| 00:10 | 2 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225600000, 3], [1767225900000, 2], [1767226200000, 2]]
```

Counts every point that reaches the aggregator, including text and booleans (bad-quality points are left out before any aggregator runs).

_KairosDB 1.3.0 returns the same values for this query._
**Edge cases:** `count` is the only range aggregator that counts text values.

## min

Smallest value in each bucket.

Parameters: the [common parameters](#parameters).

**Query** (docs.example.temp, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "min", "sampling": {"value": 5, "unit": "minutes"}}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:00 | 10.0 |
| 00:05 | 13.0 |
| 00:10 | 18.0 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225600000, 10.0], [1767225900000, 13.0], [1767226200000, 18.0]]
```

_KairosDB 1.3.0 returns the same values for this query._
## max

Largest value in each bucket.

Parameters: the [common parameters](#parameters).

**Query** (docs.example.temp, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "max", "sampling": {"value": 5, "unit": "minutes"}}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:00 | 12.0 |
| 00:05 | 15.0 |
| 00:10 | 20.0 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225600000, 12.0], [1767225900000, 15.0], [1767226200000, 20.0]]
```

The output timestamp is the bucket's first point (00:00), not the time the maximum occurred (00:01). Use `align_start_time` for bucket starts.

_KairosDB 1.3.0 returns the same values for this query._
## first

First value in each bucket, with that point's timestamp.

Parameters: the [common parameters](#parameters).

**Query** (docs.example.temp, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "first", "sampling": {"value": 5, "unit": "minutes"}}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:00 | 10 |
| 00:05 | 15 |
| 00:10 | 20 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225600000, 10], [1767225900000, 15], [1767226200000, 20]]
```

_KairosDB 1.3.0 returns the same values for this query._
## last

Last value in each bucket. The output carries the timestamp of the bucket's **last** point.

Parameters: the [common parameters](#parameters).

**Query** (docs.example.temp, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "last", "sampling": {"value": 5, "unit": "minutes"}}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:02 | 11 |
| 00:07 | 13 |
| 00:11 | 18 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225720000, 11], [1767226020000, 13], [1767226260000, 18]]
```

Note the timestamps 00:02, 00:07 and 00:11: `last` is the one range aggregator stamped with the last point.

_KairosDB 1.3.0 returns the same values for this query._
## dev

Sample standard deviation of each bucket (divides by n - 1). A bucket with one point gives 0.

Parameters: the [common parameters](#parameters).

**Query** (docs.example.temp, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "dev", "sampling": {"value": 5, "unit": "minutes"}}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:00 | 1.0 |
| 00:05 | 1.4142135623730951 |
| 00:10 | 1.4142135623730951 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225600000, 1.0], [1767225900000, 1.4142135623730951], [1767226200000, 1.4142135623730951]]
```

First bucket: mean 11, squared deviations 1 + 1 + 0 = 2, divided by n - 1 = 2, square root 1. The others: √((1 + 1) / 1) = 1.414…

_KairosDB 1.3.0 returns the same values for this query._
**Edge cases:** one point in a bucket gives 0, not an error.

## percentile

The value at a percentile of each bucket's sorted values.

| Parameter | Required | Meaning |
|---|---|---|
| `percentile` | yes | A number greater than 0 and at most 1 (`0.95` for the 95th percentile) |

and the [common parameters](#parameters).

**Query** (docs.example.temp, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "percentile", "percentile": 0.5, "sampling": {"value": 5, "unit": "minutes"}}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:00 | 11.0 |
| 00:05 | 14.0 |
| 00:10 | 19.0 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225600000, 11.0], [1767225900000, 14.0], [1767226200000, 19.0]]
```

KairoX uses the same method as KairosDB (Apache Commons Math): the position is `p × (n + 1)` in the sorted values, interpolated linearly between the two neighbours, and clamped to the smallest and largest value. For the first bucket (10, 11, 12) and p = 0.5 the position is 2, so the result is 11.

_KairosDB 1.3.0 returns the same values for this query._
With `"percentile": 0.9` the positions fall past the last value, so each bucket gives its largest value:

```json
[[1767225600000, 12.0], [1767225900000, 15.0], [1767226200000, 20.0]]
```

**Edge cases:** `percentile` must be greater than 0 and at most 1, otherwise the query is refused with `400`. KairosDB samples buckets of more than 1,028 points (so large buckets give approximate answers there); KairoX always sorts the whole bucket, so its answer is exact.

## least_squares

Fits a straight line to each bucket by least squares and returns two points on it: at the bucket's first and last timestamps.

Parameters: the [common parameters](#parameters).

**Query** (docs.example.temp, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "least_squares", "sampling": {"value": 5, "unit": "minutes"}}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:00 | 10.5 |
| 00:02 | 11.5 |
| 00:05 | 15.0 |
| 00:07 | 13.0 |
| 00:10 | 20.0 |
| 00:11 | 18.0 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225600000, 10.5], [1767225720000, 11.5], [1767225900000, 15.0], [1767226020000, 13.0], [1767226200000, 20.0], [1767226260000, 18.0]]
```

First bucket: the line through (00:00, 10), (00:01, 12), (00:02, 11) has slope 0.5 per minute and starts at 10.5, so it gives 10.5 at 00:00 and 11.5 at 00:02. A bucket with two points returns those two points; a bucket with one point returns that point.

_KairosDB 1.3.0 returns the same values for this query._
**Edge cases:** KairoX uses the same formulas as Apache Commons `SimpleRegression`, which KairosDB uses, so the results match to the last bits.

## Align the output to bucket starts

Add `"align_start_time": true` to stamp every bucket with its start (00:00, 00:05, 00:10) instead of its first point. This makes charts of several series line up:

```json
{ "name": "max", "sampling": { "value": 1, "unit": "hours" }, "align_start_time": true }
```
