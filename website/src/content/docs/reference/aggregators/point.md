---
title: "Point aggregators"
description: "diff, rate, sampler, div, scale, filter, score, sma and trim, with worked examples."
---

Point aggregators transform each point, or each pair of consecutive points. They ignore buckets, so `sampling` is not needed (except as a unit for `rate` and `sampler`).

:::note[How these examples were made]
Every result on this page was produced by a KairoX server from the sample data below, and the same query was sent to KairosDB 1.3.0 for comparison. KairoX prints whole doubles as `11.0` where KairosDB prints `11`; JSON readers see the same number.
:::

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

`docs.example.counter` (tag `site=plant1`):

| Time (UTC) | Value |
|---|---|
| 00:00 | 100 |
| 00:01 | 160 |
| 00:02 | 190 |
| 00:04 | 190 |
| 00:05 | 250 |

## diff

The difference from the previous point: `v[i] - v[i-1]`, stamped at `t[i]`.

No parameters.

**Query** (docs.example.counter, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.counter",
    "aggregators": [
      {"name": "diff"}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:01 | 60.0 |
| 00:02 | 30.0 |
| 00:04 | 0.0 |
| 00:05 | 60.0 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225660000, 60.0], [1767225720000, 30.0], [1767225840000, 0.0], [1767225900000, 60.0]]
```

The first point has no previous point, so there is one result fewer than input points.

_KairosDB 1.3.0 returns the same values for this query._
**Edge cases:** Results are doubles. Two points with the same timestamp still give a difference.

## rate

Change per unit of time between consecutive points: `(v[i] - v[i-1]) / (t[i] - t[i-1]) × unit`.

| Parameter | Required | Meaning |
|---|---|---|
| `unit` | no | Time unit of the result: `milliseconds` (default), `seconds`, `minutes`, `hours`, `days`, … |
| `sampling` | no | Used when `unit` is absent: the change per that whole period (`{"value": 5, "unit": "minutes"}` gives the change per 5 minutes) |

**Query** (docs.example.counter, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.counter",
    "aggregators": [
      {"name": "rate", "unit": "minutes"}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:01 | 60.0 |
| 00:02 | 30.0 |
| 00:04 | 0.0 |
| 00:05 | 60.0 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225660000, 60.0], [1767225720000, 30.0], [1767225840000, 0.0], [1767225900000, 60.0]]
```

From 00:02 to 00:04 the counter did not move, so the rate is 0. From 00:00 to 00:01 it rose by 60 in one minute.

_KairosDB 1.3.0 returns the same values for this query._
**Edge cases:** Pairs with the same timestamp are skipped (no division by zero). A counter that resets gives a negative rate; filter it with `filter`.

## sampler

Scales each value to a per-unit amount over the gap since the previous point: `v[i] × unit / (t[i] - t[i-1])`.

| Parameter | Required | Meaning |
|---|---|---|
| `unit` | no | As for `rate` (default milliseconds) |

**Query** (docs.example.counter, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.counter",
    "aggregators": [
      {"name": "sampler", "unit": "minutes"}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:01 | 160.0 |
| 00:02 | 190.0 |
| 00:04 | 95.0 |
| 00:05 | 250.0 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225660000, 160.0], [1767225720000, 190.0], [1767225840000, 95.0], [1767225900000, 250.0]]
```

The point at 00:04 (190) came two minutes after the previous one, so it becomes 190 / 2 = 95 per minute.

_KairosDB 1.3.0 returns the same values for this query._
**Edge cases:** Pairs with the same timestamp are skipped. The first point gives no result.

## div

Divides each value by `divisor`.

| Parameter | Required | Meaning |
|---|---|---|
| `divisor` | yes | Any number except 0 |

**Query** (docs.example.temp, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "div", "divisor": 2}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:00 | 5.0 |
| 00:01 | 6.0 |
| 00:02 | 5.5 |
| 00:05 | 7.5 |
| 00:07 | 6.5 |
| 00:10 | 10.0 |
| 00:11 | 9.0 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225600000, 5.0], [1767225660000, 6.0], [1767225720000, 5.5], [1767225900000, 7.5], [1767226020000, 6.5], [1767226200000, 10.0], [1767226260000, 9.0]]
```

_KairosDB 1.3.0 returns the same values for this query._
**Edge cases:** A `divisor` of 0 is refused with `400`.

## scale

Multiplies each value by `factor`.

| Parameter | Required | Meaning |
|---|---|---|
| `factor` | yes | Any number; negative and fractional factors work |

**Query** (docs.example.temp, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "scale", "factor": 0.1}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:00 | 1.0 |
| 00:01 | 1.2000000000000002 |
| 00:02 | 1.1 |
| 00:05 | 1.5 |
| 00:07 | 1.3 |
| 00:10 | 2.0 |
| 00:11 | 1.8 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225600000, 1.0], [1767225660000, 1.2000000000000002], [1767225720000, 1.1], [1767225900000, 1.5], [1767226020000, 1.3], [1767226200000, 2.0], [1767226260000, 1.8]]
```

Floating-point arithmetic shows through: 12 × 0.1 is `1.2000000000000002`, exactly as in KairosDB.

_KairosDB 1.3.0 returns the same values for this query._
## filter

Drops every point for which `value <filter_op> threshold` is **true**, and keeps the rest.

| Parameter | Required | Meaning |
|---|---|---|
| `filter_op` | no | `lt`, `lte`, `gt`, `gte`, `equal` (default) or `ne` |
| `threshold` | yes | The number to compare with |

**Query** (docs.example.temp, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "filter", "filter_op": "lt", "threshold": 12}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:01 | 12 |
| 00:05 | 15 |
| 00:07 | 13 |
| 00:10 | 20 |
| 00:11 | 18 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225660000, 12], [1767225900000, 15], [1767226020000, 13], [1767226200000, 20], [1767226260000, 18]]
```

`lt` with threshold 12 drops the values below 12 (10 and 11). Think of it as "filter out", not "keep".

_KairosDB 1.3.0 returns the same values for this query._
**Edge cases:** Long values stay longs. KairoX also accepts a numeric string such as `"12"` as `threshold`.

## score

Replaces each value by the number of thresholds it is above (a double).

| Parameter | Required | Meaning |
|---|---|---|
| `thresholds` | yes | A list of `{"value": n, "boundary": "superior" \| "inferior"}`. `superior` (default) counts when the value is greater than `n`; `inferior` counts when it is greater than or equal |
| `order` | no | `ascending` (default) or `descending`: count down instead (number of thresholds minus the score) |

**Query** (docs.example.temp, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "score", "thresholds": [{"value": 12}, {"value": 15, "boundary": "inferior"}]}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:00 | 0.0 |
| 00:01 | 0.0 |
| 00:02 | 0.0 |
| 00:05 | 2.0 |
| 00:07 | 1.0 |
| 00:10 | 2.0 |
| 00:11 | 2.0 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225600000, 0.0], [1767225660000, 0.0], [1767225720000, 0.0], [1767225900000, 2.0], [1767226020000, 1.0], [1767226200000, 2.0], [1767226260000, 2.0]]
```

12 is not above the `superior` threshold 12, so it scores 0. 15 meets the `inferior` threshold 15 and is above 12, so it scores 2.

_KairosDB 1.3.0 returns the same values for this query._
## sma

Simple moving average of the last `size` points.

| Parameter | Required | Meaning |
|---|---|---|
| `size` | yes | A whole number of at least 1 |

**Query** (docs.example.temp, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "sma", "size": 3}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:02 | 11.0 |
| 00:05 | 12.666666666666666 |
| 00:07 | 13.0 |
| 00:10 | 16.0 |
| 00:11 | 17.0 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225720000, 11.0], [1767225900000, 12.666666666666666], [1767226020000, 13.0], [1767226200000, 16.0], [1767226260000, 17.0]]
```

The first result is at the third point (00:02): (10 + 12 + 11) / 3 = 11. Then (12 + 11 + 15) / 3 = 12.67, and so on.

_KairosDB 1.3.0 returns the same values for this query._
**Edge cases:** Fewer than `size` points give no output.

## trim

Drops the first point, the last point or both.

| Parameter | Required | Meaning |
|---|---|---|
| `trim` | no | `first`, `last` or `both`. Without it nothing is dropped |

**Query** (docs.example.temp, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "trim", "trim": "both"}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:01 | 12 |
| 00:02 | 11 |
| 00:05 | 15 |
| 00:07 | 13 |
| 00:10 | 20 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225660000, 12], [1767225720000, 11], [1767225900000, 15], [1767226020000, 13], [1767226200000, 20]]
```

`both` removes 00:00 and 00:11.

_KairosDB 1.3.0 returns the same values for this query._
**Edge cases:** `trim` works on the whole result of the query, so use it to cut partial buckets: put it after a range aggregator to drop the first and last bucket.
