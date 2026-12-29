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
| Start from | [How far back](#how-far-back-it-goes) the first run reads | The last day |
| Time zone | [Where a day begins](#days-in-your-time-zone) | Yours |
| Recalculate after late values | [What happens to values that arrive late](#values-that-arrive-late) | Off |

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

**Start from** in the form says how far back the first run reads: the last day
(for a roll-up every day or longer: the last interval), the last month, the
last year, or all data. A long history takes a while the first time. Later runs
carry on from where the last one stopped.

To change it later, choose **Edit JSON** (`</>`) in the list, change
`start_relative` and save. The task starts again from there:

```json
"start_relative": { "value": 1, "unit": "years" }
```

A run always begins at a full hour, day or month. If you start an hourly
roll-up at 15:20 from the last day, its first value covers all of 15:00 to 16:00
yesterday.

The current hour is stored too and updated on every run until the hour is
over, so the last value can still change.

## Days in your time zone

A day has to begin somewhere. **Time zone** in the form says where; it starts
with the zone of your computer.

| Time zone | A daily total in India runs from |
|---|---|
| `Asia/Kolkata` | midnight to midnight |
| UTC | 5:30 AM to 5:30 AM |

Roll-ups made before this field existed use UTC. To change one, add the zone to
`query` in its JSON: `"time_zone": "Asia/Kolkata"`. The days then begin at other
times, so save it under a new name.

The task itself still runs at full intervals of UTC. A daily roll-up in
`Asia/Kolkata` runs at 5:30 AM and then has all of the day before.

## Values that arrive late

A data logger loses its connection for a week. It keeps measuring, once a
second, and when it is back it sends 604,800 readings for hours that ended long
ago. What happens to an hourly roll-up depends on a switch:

| Recalculate after late values | The 168 hours of that week |
|---|---|
| **Off** (the default) | stay empty; only the current hour is filled |
| **On** | are all calculated, each hour once and not once for each reading |

It works the same when you **correct** a reading, or **delete** readings: with
the switch on, the hours they belong to are calculated again.

Turn it on for a roll-up with the switch under **Late values** in the list, or
in the form when you make it.

![The list of roll-ups. The switch under Late values is on for Hourly power and off for Daily power.](../../../assets/rollups/late-switch.png)

### How it works

1. A reading arrives for an hour that is over. KairoX notes that hour. More
   readings for the same hour change nothing: it is already noted.
2. When nothing has arrived for the noted hours for one minute, they are
   calculated again. During a long upload this happens after ten minutes at the
   latest, and once more at the end.
3. The notes are deleted.

The notes are small entries in the database, not copies of readings. They
survive a restart, and in a cluster every server sees them. The
[test report](../../benchmarks/late-rollups/) shows how this was checked.

### Turning it on for an existing roll-up

A popup asks what to do with values that arrived late **before** you turned it
on. KairoX has no notes about those, so it calculates the roll-up again from a
date you choose: its own start (often only the last day), the last month, the
last year, or everything. Late values older than that are not found.

![The popup: Values that arrived late before now, with the choice Add those since the roll-up's own start. Buttons: Not now and Turn on.](../../../assets/rollups/late-popup.png)

Turning it off leaves all values as they are.

### Before you turn it on

- **Deleting readings deletes their roll-up values too.** If you delete old
  readings to save space and want to keep the hourly values, turn the switch off
  first.
- **It costs some work.** To calculate an hour again, KairoX reads that hour of
  every series of the metric. Readings that arrive on time cost almost nothing.
- **The length must fit a day**: minutes and hours that divide a day evenly
  (such as 1, 2, 3, 4, 6, 8 or 12 hours), or one day, week, month or year. KairoX
  tells you when a roll-up does not fit.
- **Each roll-up needs a name of its own** under **Save as**.
- With `twa`, each hour also uses the last reading of the hour before.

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
