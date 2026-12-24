---
title: "gaps and save_as"
description: "Show empty buckets as nulls, and store a query's result as a new metric."
---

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

## gaps

Makes missing data visible on charts. Points pass through unchanged, and every empty `sampling` bucket from the query start to the query end gets a `null` value at the bucket start.

| Parameter | Required | Meaning |
|---|---|---|
| `sampling` | yes | Bucket width; buckets follow the [range aggregator rules](../range/#bucketing-rules) |
| `trim` | no | `true` leaves out empty buckets before the first point and after the last one |

**Query** (docs.example.temp, 00:00 to 00:13 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226380000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "gaps", "sampling": {"value": 2, "unit": "minutes"}}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:00 | 10 |
| 00:01 | 12 |
| 00:02 | 11 |
| 00:05 | 15 |
| 00:07 | 13 |
| 00:08 | `null` |
| 00:10 | 20 |
| 00:11 | 18 |
| 00:12 | `null` |

As JSON (`queries[0].results[0].values`):

```json
[[1767225600000, 10], [1767225660000, 12], [1767225720000, 11], [1767225900000, 15], [1767226020000, 13], [1767226080000, null], [1767226200000, 20], [1767226260000, 18], [1767226320000, null]]
```

With 2-minute buckets from 00:00 to 00:13, the buckets 00:08 to 00:10 and 00:12 to 00:14 hold no point, so `null` values appear at 00:08 and 00:12. Every other bucket has at least one point.

_KairosDB 1.3.0 returns the same values for this query._
**Edge cases:** put `gaps` last in the chain. A query that would answer with more than a million `null` points is refused with `400`; use a larger `sampling`.

## save_as

Returns the points unchanged and also writes them to the metric `metric_name`, so a query can store its own result (a downsampled copy, for example). It needs write access.

| Parameter | Required | Meaning |
|---|---|---|
| `metric_name` | yes | The metric to write to |
| `tags` | no | Tags added to the saved series, such as `{"copy": "yes"}` |
| `add_saved_from` | no | `false` leaves out the `saved_from` tag (default `true`) |
| `ttl` | no | Accepted and ignored: data is kept according to the keyspace retention |

**Query** (docs.example.temp, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "save_as", "metric_name": "docs.example.temp.copy", "tags": {"copy": "yes"}}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:00 | 10 |
| 00:01 | 12 |
| 00:02 | 11 |
| 00:05 | 15 |
| 00:07 | 13 |
| 00:10 | 20 |
| 00:11 | 18 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225600000, 10], [1767225660000, 12], [1767225720000, 11], [1767225900000, 15], [1767226020000, 13], [1767226200000, 20], [1767226260000, 18]]
```

The query returns the original points.

_KairosDB 1.3.0 returns the same values for this query._
A query of `docs.example.temp.copy` afterwards returns the same seven values, with the tags `{"copy": "yes", "saved_from": "docs.example.temp"}`. The saved series get:

- the `group_by` tag values of the result,
- the `tags` you give,
- `saved_from` set to the source metric, unless `"add_saved_from": false`,
- with [`across_series`](../../../guides/across-series/), the tag `across_series` naming the aggregator, such as `sum`. The combined values are saved, and `save_as` must be last.

**Edge cases:** KairosDB stores nothing when the saved series would have no tag; KairoX refuses such a query with `400` instead, so the loss is not silent. Put `save_as` after the aggregators whose result you want to keep.
