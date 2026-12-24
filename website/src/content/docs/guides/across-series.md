---
title: Per series and across series
description: The two directions of aggregation, along time (horizontal) and over series (vertical), with diagrams and worked examples.
---

"What was the total of all my tanks each hour?" needs two calculations, not
one: first a value for **each tank**, then the total **of the tanks**.

| | Per series | Across series |
|---|---|---|
| Also called | Horizontal: along time | Vertical: over the series |
| Turns | Many readings of **one** series into one value per time slot | The values of **many** series in one time slot into one value |
| Answers | What was the average of tank A from 10:00 to 11:00? | What was the highest of those averages? Their total? |
| In a query | `aggregators` | `across_series` |

It works for any metric and any tags. A **series** is one metric with one
combination of tags, whatever they are called: a tank, a server, a meter.

## The two steps

Three tanks write to `tank.level`, three readings each between 10:00 and
11:00. The query asks for the hourly average per series, then the minimum,
maximum, average and sum across series.

![Step 1 averages each tank over the hour: 20, 30 and 50. Step 2 combines the three averages: min 20, max 50, avg 33.33, sum 100.](../../../assets/across-series/two-steps.svg)

1. **Per series.** The readings of each tank become one value for the hour:
   A 20, B 30, C 50.
2. **Across series.** Those three values become one: the lowest is 20, the
   highest 50, the average 33.33 and the sum 100.

## Without the second step

A query with only `aggregators` works as in KairosDB: the readings of all
series are first mixed into one pool.

![All nine readings in one pool: min 10, max 60, avg 33.33, sum 300.](../../../assets/across-series/pooled.svg)

| | One pool | Per series, then across | Why they differ |
|---|---|---|---|
| Minimum | 10 | 20 | One low reading of A, or the tank with the lowest average |
| Maximum | 60 | 50 | One high reading of C, or the tank with the highest average |
| Average | 33.33 | 33.33 | The same here, by luck: see below |
| Sum | 300 | 100 | Every reading added up, or one value per tank added up |

The pooled sum also depends on how often the tanks report. With a reading
every minute instead of every 20 minutes it would be about 6,000, with the
tanks just as full.

**The average is only the same if every series has equally many readings.**
Suppose tank C reports twice as often and sends 40, 40, 50, 50, 60, 60. Its own
average is still 50, but in the pool it now counts double:

| | One pool | Per series, then across |
|---|---|---|
| Average | (60 + 90 + 300) / 12 = **37.5** | (20 + 30 + 50) / 3 = **33.33** |

Neither is wrong; they answer different questions. Use the pool for "what was
the lowest reading anywhere?", and the two steps for anything about the
series as a whole.

## In the web UI

On the **Query** page, add an aggregator with a time slot, such as *Average,
every 1 hour*. The section **Across series** appears below it. Choose one or
more of *Average*, *Minimum*, *Maximum*, *Sum* and *Count*; each gives its own
line. **Off** mixes the readings in one pool.

![The Query page with an hourly average per series, and minimum, maximum, average and sum across series.](../../../assets/across-series/query-page.jpg)

Until you choose, the page picks what fits the aggregator above:

| Last aggregator with a time slot | Across series |
|---|---|
| Minimum, maximum or sum | The same |
| Count | Sum: the total number of readings |
| First or last | Off, because these can be text |
| Trend line | Not available: its points have no shared time slots |
| Any other | Average |

Links saved before this option existed still show the same chart: they open
with it off.

## In the API

Add `across_series` to the metric:

```json
{
  "start_absolute": 1767261600000,
  "end_absolute": 1767265199999,
  "metrics": [{
    "name": "tank.level",
    "aggregators": [
      { "name": "avg", "sampling": { "value": 1, "unit": "hours" } }
    ],
    "across_series": { "aggregators": ["min", "max", "avg", "sum"] }
  }]
}
```

One result comes back for each aggregator. This is the one for `sum`:

```json
{
  "name": "tank.level",
  "group_by": [{ "name": "type", "type": "number" }],
  "tags": { "area": ["north", "south"], "tank": ["A", "B", "C"] },
  "across_series": {
    "aggregator": "sum",
    "series": 3,
    "series_count": [[1767261600000, 3]]
  },
  "values": [[1767261600000, 100.0]]
}
```

Without `across_series` nothing changes, so KairosDB clients get the answers
they always got.

| Aggregator | Gives, for each time slot |
|---|---|
| `avg` | The mean of the series' values |
| `min`, `max` | The lowest or highest of them |
| `sum` | Their total |
| `count` | How many series had a value |

## Inside groups

With [group by](../../api/query/#group-by) on a tag, the second step runs inside each group. Tanks
A and B are in the north, C is in the south. Average per series, sum across
series, grouped by `area`:

![A and B, 20 and 30, add up to 50 for the north. C alone gives 50 for the south.](../../../assets/across-series/groups.svg)

```json
"group_by": [{ "name": "tag", "tags": ["area"] }],
"across_series": { "aggregators": ["sum"] }
```

Group by the tag that names each series (here `tank`) and every group holds
one series, so the second step has nothing to combine.

## Missing data

A series with no value in a time slot is **left out of that slot**. It does
not count as 0. Say tank B sends nothing from 11:00 to 12:00:

| Hour | A | B | C | `sum` | `avg` | `series_count` |
|---|---|---|---|---|---|---|
| 10:00 | 20 | 30 | 50 | 100 | 33.33 | 3 |
| 11:00 | 20 | – | 50 | 70 | 35 | **2** |

The total did not really fall by 30: one tank is missing. `series_count` shows
it, next to `series`, the number of series with data anywhere in the time
range. On the Query page the box **Series per slot** then reads **Some series missing**.

To fill the hole instead, use an aggregator per series that does so, such as
[`interpolate` or `at_time`](../../reference/aggregators/historian/).

## Which pair do I need?

| Question | Per series | Across series |
|---|---|---|
| Total power of all meters, per hour | `avg` | `sum` |
| Total pieces made on all lines, per day | `sum` | `sum` |
| The hottest oven, by its hourly average | `avg` | `max` |
| The highest single reading of any oven | `max` | `max` |
| The combined average, each sensor counting the same | `avg` | `avg` |
| How many sensors reported each hour | `count` | `count` |
| How many readings arrived in total | `count` | `sum` |

## Rules

- `aggregators` needs at least one aggregator with a time slot (`sampling`),
  such as `avg`, `twa` or `percentile`, so that all series have a value at the same times.
  `least_squares` alone does not do that.
- The per-series chain can be longer. All of it runs on each series before the
  series are combined: `avg` then `scale`, for example.
- Results carry the **start** of their time slot, or its end with
  `align_end_time`.
- Text values and values of bad quality do not take part.
- `limit` counts combined values per result, not readings.
- [`save_as`](../../reference/aggregators/special/#save_as) goes last and stores the combined values, with the tag
  `across_series` naming the aggregator. [Roll-ups](../rollups/#one-value-for-all-series)
  work the same way.
