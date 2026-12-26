---
title: "Roll-ups: downsample time-series data"
description: Keep small hourly or daily summaries of your data so long charts open fast. What a roll-up does and how to set one up, with examples.
---

## What a roll-up does

A roll-up makes a small summary of a metric on a timer and stores it as a
**new metric**.

A power meter read every second makes 86,400 values a day, over 31 million a
year. A chart of the year does not need them: one average per hour is 8,760
values and looks the same on the screen.

| | Original | Hourly roll-up |
|---|---|---|
| Metric | `plant.power` | `plant.power.avg_1h` |
| Values per day | 86,400 | 24 |
| Use it for | The last hours, finding a short spike | Weeks, months and years |

The original data stays as it is. A roll-up only adds.

## An example with numbers

Two meters write to `plant.power`. Here are two hours of data:

| Time | `meter=M1` | `meter=M2` |
|---|---|---|
| 10:00 | 40 | 10 |
| 10:20 | 50 | 10 |
| 10:40 | 60 | 10 |
| 11:00 | 70 | 20 |
| 11:20 | 80 | 20 |
| 11:40 | 90 | 20 |

An hourly average, grouped by `meter`, stores four values in
`plant.power.avg_1h`:

| Time | `meter=M1` | `meter=M2` |
|---|---|---|
| 10:00 | 50 | 10 |
| 11:00 | 80 | 20 |

The value at 10:00 is the average of everything from 10:00 up to 11:00. It
carries the time the hour **started**.

## Fill in the form

Open **Rollups → New roll-up** (administrators only):

| Field | What to enter | For the example |
|---|---|---|
| Name | A name for the task, for people | Hourly power |
| Metric | The metric to read | `plant.power` |
| Save as | The new metric for the summary. Say in the name what it is, and never use the name of the original | `plant.power.avg_1h` |
| Aggregator | How many values become one | `avg` |
| Every | How often it runs, and how much time each value covers | 1 hours |
| Group by tags | Which tags to keep apart | `meter` |

**Create roll-up**, then press **Run now** (▶) in the list to see the first
result without waiting for the next hour. To look at it, open **Query**, pick
`plant.power.avg_1h` and group by the tag `meter`.

## Choose the aggregator

For the values 40, 50 and 60 in one hour:

| Aggregator | Gives | Use it for |
|---|---|---|
| `avg` | 50 | The typical level: temperature, power |
| `twa` | 50 (steps) | The typical level of a [compressed metric](#compressed-metrics), or of values that arrive unevenly |
| `max` | 60 | Peaks: highest demand, highest pressure |
| `min` | 40 | Dips: lowest level, lowest voltage |
| `sum` | 150 | Totals of amounts: pieces made in each minute. Not for a level such as a temperature |
| `count` | 3 | How many values arrived, to find gaps |
| `first`, `last` | 40, 60 | The reading at the start or end: an energy counter |
| `dev` | 10 | How much the value varies |
| `percentile` | 60 | "95 % of the values were below this": the high end without a rare spike. To use another percentage, change `0.95` in the task's JSON |

An average hides peaks. If peaks matter, make a second roll-up with `max`.

## Group by tags

Without a group, **all series of the metric are mixed into one value**. For
the example:

| Time | Grouped by `meter` | No group |
|---|---|---|
| 10:00 | M1: 50, M2: 10 | 30 |
| 11:00 | M1: 80, M2: 20 | 50 |

30 is the average of both meters together, and you cannot get M1 back out of
it. Name every tag you will want to filter by later, separated by commas:
`site, meter`. The other tags are not kept.

### One value for all series

The 30 in the table mixes the readings of both meters. For the **total** of the
plant, average each meter first and then add the meters up. Choose **Edit JSON**
(`</>`) and add `across_series` next to `aggregators`:

```json
"aggregators": [{ "name": "avg", "sampling": { "value": 1, "unit": "hours" } }],
"across_series": { "aggregators": ["sum"] }
```

That stores 60 for 10:00 and 100 for 11:00, with the tag `across_series` = `sum`.
See [Per series and across series](../across-series/).

## How far back it goes

The first run reads the last day (for a roll-up every day or longer: the last
interval). Later runs carry on from there.

To summarise older data too, choose **Edit JSON** (`</>`) in the list and
change `start_relative`, for example to a year, then save. The task starts
again from there:

```json
"start_relative": { "value": 1, "unit": "years" }
```

The current hour is stored too and updated on every run until the hour is
over, so the last value can still change. Values that arrive late, for an hour
that is already over, are not added.

## Compressed metrics

If the metric has a [compression rule](../compression/), `avg` counts only
the stored points and can be wrong
([why](../compression/#averages-of-compressed-data)). Use the time-weighted
average instead: choose `twa (straight lines)` for swinging door, or
`twa (steps)` for deadband.

In the task's JSON you will see two aggregators. A roll-up needs one ordinary
aggregator, so the form puts `last` after `twa`; it passes the value on
unchanged:

```json
"aggregators": [
  { "name": "twa", "sampling": { "value": 1, "unit": "hours" } },
  { "name": "last", "sampling": { "value": 1, "unit": "hours" } }
]
```

`twa (steps)` adds `"interpolation": "step"` to `twa`.

## Good to know

- Deleting a task keeps the values it has written.
- Do not average averages of different lengths. For a daily average, make a
  second roll-up from the original metric, not from the hourly one.
- The full JSON, the endpoints and what happens after a failed run:
  [Rollups API](../../api/rollups/).
