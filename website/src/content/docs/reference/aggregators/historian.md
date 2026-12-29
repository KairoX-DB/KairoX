---
title: "Historian aggregates"
description: "twa, interpolate, at_time and duration_in_state: time-weighted aggregates for process data (KairoX only)."
---

For process data, the time a value was held matters more than how many samples were taken: a sensor that reports every second while a pump runs and every minute while it is idle makes `avg` lean toward the running value. These four weigh by time instead. KairosDB has none of them.

All need a `sampling`. Results are stamped with the **bucket start**, and buckets follow the [range aggregator rules](../range/#bucketing-rules).

| Parameter | Used by | Meaning |
|---|---|---|
| `sampling` | all | Bucket width |
| `interpolation` | `twa`, `interpolate` | `linear` (default) or `step` (a value holds until the next point: right for set points and on/off signals) |
| `state` | `duration_in_state` | The value to time: a number, `true`/`false` or a text such as `"RUNNING"` |
| `unit` | `duration_in_state` | Unit of the result: `milliseconds` (default), `seconds`, `minutes`, `hours`, … |

Nothing is extrapolated, and only points inside the query range are used: start the query a little earlier when the value just before the first bucket matters.

**Gaps.** A point with bad quality says that nothing is known from then on. The last good value holds up to that point, and the time from there to the next good value counts neither in the average nor in the state. A bucket that lies wholly in such a gap has no result. For example, a temperature of 10 with a bad point at 00:20 and a good 20 at 00:50:

| Hour from 00:00 | Result of `twa` with `linear` |
|---|---|
| 00:00 to 00:20 | counts as 10 |
| 00:20 to 00:50 | left out |
| 00:50 to 01:00 | counts as 20 |
| **The hour** | **13.33** (20 minutes of 10 and 10 minutes of 20) |

This applies when each result comes from one series (group by the tags that tell the series apart, or use [across series](../../../guides/across-series/)) and no aggregator that makes buckets, such as `avg`, runs before. Otherwise the good points are joined.

:::note[How these examples were made]
Every result on this page was produced by a KairoX server from the sample data below, KairoX prints whole doubles as `11.0` where KairosDB prints `11`; JSON readers see the same number.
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

`docs.example.pump` (tag `site=plant1`):

| Time (UTC) | Value |
|---|---|
| 00:00 | 0 |
| 00:03 | 1 |
| 00:07 | 0 |
| 00:08 | 1 |

With `"sampling": {"value": 5, "unit": "minutes"}` and the query starting at 00:00, the buckets are 00:00 to 00:05, 00:05 to 00:10 and 00:10 to 00:15 (each includes its start and excludes its end). The first bucket holds 10, 12 and 11, the second 15 and 13, the third 20 and 18.

## twa

Time-weighted average: the area under the line divided by the time the data covers in the bucket. A bucket edge between two points uses the value interpolated there.

**Query** (docs.example.temp, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "twa", "sampling": {"value": 5, "unit": "minutes"}}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:00 | 12.3 |
| 00:05 | 15.5 |
| 00:10 | 19.0 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225600000, 12.3], [1767225900000, 15.5], [1767226200000, 19.0]]
```

First bucket: 10→12 over one minute (area 11), 12→11 (area 11.5), then 11→15 over three minutes up to the bucket end at 00:05 (area 39). (11 + 11.5 + 39) / 5 = 12.3. Compare `avg`, which gives 11. The last bucket ends at the last point (00:11), so only 00:10 to 00:11 counts: (20 + 18) / 2 = 19.

_KairosDB 1.3.0 has no such aggregator (it answers `400`)._
With `"interpolation": "step"` each value holds until the next point:

```json
[[1767225600000, 11.0], [1767225900000, 13.8], [1767226200000, 20.0]]
```

First bucket: (10 × 1 + 12 × 1 + 11 × 3) / 5 = 11.

## interpolate

The value at each bucket start, interpolated between the points before and after it.

**Query** (docs.example.temp, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "interpolate", "sampling": {"value": 5, "unit": "minutes"}}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:00 | 10.0 |
| 00:05 | 15.0 |
| 00:10 | 20.0 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225600000, 10.0], [1767225900000, 15.0], [1767226200000, 20.0]]
```

Every bucket start here falls exactly on a point. A bucket start between two points gets the value on the line between them (with `step`, the earlier point's value). A bucket start before the first point or after the last one gets no value.

_KairosDB 1.3.0 has no such aggregator (it answers `400`)._
## at_time

The value at each bucket start, holding the last point at or before it (sample and hold). It keeps the value's type, so it works for text states and booleans too.

**Query** (docs.example.temp, 00:00 to 00:15 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226500000,
  "metrics": [{
    "name": "docs.example.temp",
    "aggregators": [
      {"name": "at_time", "sampling": {"value": 5, "unit": "minutes"}}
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
| 00:15 | 18 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225600000, 10], [1767225900000, 15], [1767226200000, 20], [1767226500000, 18]]
```

The query end (00:15) is itself a bucket start, so it gets a fourth value: 18, the last point before it.

_KairosDB 1.3.0 has no such aggregator (it answers `400`)._
## duration_in_state

How long the value equalled `state` in each bucket. Each value holds until the next point; the last one holds until the query end.

**Query** (docs.example.pump, 00:00 to 00:10 UTC on 1 January 2026):

```json
{
  "start_absolute": 1767225600000,
  "end_absolute": 1767226200000,
  "metrics": [{
    "name": "docs.example.pump",
    "aggregators": [
      {"name": "duration_in_state", "state": 1, "unit": "seconds", "sampling": {"value": 5, "unit": "minutes"}}
    ]
  }]
}
```

**Result:**

| Time (UTC) | Value |
|---|---|
| 00:00 | 120.0 |
| 00:05 | 240.0 |
| 00:10 | 0.0 |

As JSON (`queries[0].results[0].values`):

```json
[[1767225600000, 120.0], [1767225900000, 240.0], [1767226200000, 0.0]]
```

The pump was 1 from 00:03 to 00:07 and from 00:08 on. In the first bucket that is 00:03 to 00:05 (120 s); in the second, 00:05 to 00:07 and 00:08 to 00:10 (240 s). The query ends at 00:10, so the third bucket gets 0.

_KairosDB 1.3.0 has no such aggregator (it answers `400`)._
`duration_in_state` matches `"state": "RUNNING"` against text values and `"state": true` against booleans, so it works on state signals written as text.
