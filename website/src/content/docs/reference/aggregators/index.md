---
title: Time-series aggregators
description: "What each KairoX aggregator does, its parameters, and how to chain aggregators in a query."
---

Aggregators turn raw points into the numbers you want: averages per 15 minutes, daily totals, rates of change. A metric's `aggregators` array is a **chain**: each aggregator runs on the output of the one before it.

KairoX implements **all 21 aggregators of KairosDB 1.3** (the list its `/api/v1/features/aggregators` returns) and four historian aggregates of its own. Every page below has a worked example for each aggregator: the query, the sample data, and the result a real server returned.

| Aggregator | Kind | Parameters | Output |
|---|---|---|---|
| [`avg`](range/#avg) | range | `sampling` | Mean of the bucket |
| [`count`](range/#count) | range | `sampling` | Number of points in the bucket (a long) |
| [`dev`](range/#dev) | range | `sampling` | Sample standard deviation (0 for a single point) |
| [`first`](range/#first) | range | `sampling` | First value in the bucket |
| [`last`](range/#last) | range | `sampling` | Last value in the bucket |
| [`least_squares`](range/#least_squares) | range | `sampling` | Two points on the fitted line |
| [`max`](range/#max) | range | `sampling` | Largest value |
| [`min`](range/#min) | range | `sampling` | Smallest value |
| [`percentile`](range/#percentile) | range | `sampling`, `percentile` | Value at the percentile (exact) |
| [`sum`](range/#sum) | range | `sampling` | Sum of the bucket |
| [`diff`](point/#diff) | point | | Difference from the previous point |
| [`div`](point/#div) | point | `divisor` | Each value divided by `divisor` |
| [`scale`](point/#scale) | point | `factor` | Each value multiplied by `factor` |
| [`rate`](point/#rate) | point | `unit` | Change per unit of time |
| [`sampler`](point/#sampler) | point | `unit` | Value per unit of time since the previous point |
| [`filter`](point/#filter) | point | `filter_op`, `threshold` | Drops the points that match |
| [`score`](point/#score) | point | `thresholds`, `order` | How many thresholds each value is above |
| [`sma`](point/#sma) | point | `size` | Moving average of the last `size` points |
| [`trim`](point/#trim) | point | `trim` | Drops the first, last or both points |
| [`gaps`](special/#gaps) | other | `sampling`, `trim` | Points unchanged, plus `null` in empty buckets |
| [`save_as`](special/#save_as) | other | `metric_name`, `tags` | Points unchanged; also stored as another metric |
| [`twa`](historian/#twa) | historian | `sampling`, `interpolation` | Time-weighted average |
| [`interpolate`](historian/#interpolate) | historian | `sampling`, `interpolation` | Value at each bucket start |
| [`at_time`](historian/#at_time) | historian | `sampling` | Last value at or before each bucket start |
| [`duration_in_state`](historian/#duration_in_state) | historian | `sampling`, `state`, `unit` | Time spent in `state` |

## Per series or across series

An aggregator on this page works **along time** (horizontal): many readings
become one value per bucket. If a query matches several series, their readings
are pooled first, as in KairosDB.

To get a value per series and then combine the series (vertical), add
[`across_series`](../../guides/across-series/) next to `aggregators`. For three
series that average 20, 30 and 50 in one bucket:

| `across_series` | Result | Meaning |
|---|---|---|
| `min` | 20 | Lowest of the series' values |
| `max` | 50 | Highest of them |
| `avg` | 33.33 | Their mean; each series counts the same |
| `sum` | 100 | Their total |
| `count` | 3 | How many series had a value |

## Chains

Aggregators run in the order given. This chain turns a counter into a rate per minute, then keeps the highest rate in each 5-minute bucket:

:::note[How these examples were made]
Every result on this page was produced by a KairoX server from the sample data below, and the same query was sent to KairosDB 1.3.0 for comparison. KairoX prints whole doubles as `11.0` where KairosDB prints `11`; JSON readers see the same number.
:::

`docs.example.counter` (tag `site=plant1`):

| Time (UTC) | Value |
|---|---|
| 00:00 | 100 |
| 00:01 | 160 |
| 00:02 | 190 |
| 00:04 | 190 |
| 00:05 | 250 |

**Query** (docs.example.counter, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.counter",
    "aggregators": [
      {"name": "rate", "unit": "minutes"},
      {"name": "max", "sampling": {"value": 5, "unit": "minutes"}}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:01 | 60.0 |
| 00:05 | 60.0 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225660000, 60.0], [1767225900000, 60.0]]
```

`rate` gives 60 (00:01), 30 (00:02), 0 (00:04) and 60 (00:05). `max` then takes 60 from the first bucket, stamped with that bucket's first point (00:01), and 60 from the second.

_KairosDB 1.3.0 returns the same values for this query._
## Values that are not numbers

Numeric aggregators count booleans as 0 and 1 and skip text values. `count`, `first`, `last`, `gaps`, `trim`, `save_as`, `at_time` and `duration_in_state` take text as it is. Points with bad quality are left out before the first aggregator runs; see [data quality](../../api/write/#data-quality).

## Errors

An unknown name or a bad parameter is refused with `400` and a message naming the aggregator, such as `query.metric[0].aggregators[0] percentile must be greater than 0 and less than or equal to 1`.
