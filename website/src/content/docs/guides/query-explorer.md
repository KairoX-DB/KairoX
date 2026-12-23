---
title: Query Explorer
description: Find a metric, split it into lines, summarise it and filter it, with one small example used throughout.
---

The **Query** page draws a chart from your data without writing any code.
Fill in the form from top to bottom and press **Run query** (Ctrl+Enter).

This page uses one small example. Two power meters write to the metric
`plant.power`, in kW:

| Time | `meter=M1` | `meter=M2` |
|---|---|---|
| 10:00 | 40 | 10 |
| 10:20 | 50 | 10 |
| 10:40 | 60 | 10 |
| 11:00 | 70 | 20 |
| 11:20 | 80 | 20 |
| 11:40 | 90 | 20 |

## Metric and series

A **metric** is the name of a measurement: `plant.power`. A **tag** is a
label on it: `meter=M1`. Each combination of tags is one **series**, so this
is one metric with two series.

## Group by

Splits the result into several lines. With no group, all series are combined
into **one line**, which jumps between the meters.

| Group by | You get | Example |
|---|---|---|
| Nothing | One line | Both meters mixed |
| Tag `meter` | One line per meter | M1 and M2, side by side |
| Time | One line per part of a period | One line per hour of the day, to compare mornings with evenings |
| Value | One line per range of values | Sizes of 50: values 0 to 49 and 50 to 99 apart |

You will want a tag group nearly every time.

## Aggregators

Turn many readings into fewer, more useful numbers. With no aggregator you
see the raw readings: fine for an hour, slow for a year.

**Average, every 1 hour**, grouped by `meter`:

| Time | M1 | M2 |
|---|---|---|
| 10:00 | 50 | 10 |
| 11:00 | 80 | 20 |

| I want to know | Aggregator |
|---|---|
| The typical value per hour | Average, every 1 hour |
| The same for a [compressed metric](../compression/#averages-of-compressed-data) | Time-weighted average, every 1 hour |
| The peak of each day | Maximum, every 1 day |
| How fast it changes | Rate of change |
| A smoother line | Moving average |
| Where data is missing | Mark gaps |

Every aggregator has a worked example in the
[reference](../../reference/aggregators/).

### Order matters

Aggregators run from top to bottom, each on the result of the one above. For
M1:

| First | Then | 10:00 | 11:00 |
|---|---|---|---|
| Average, every 1 hour | Scale × 0.001 | 0.05 | 0.08 |

The average turns 40, 50 and 60 into 50, and the scale turns 50 kW into
0.05 MW. Some pairs give a different answer the other way round: *Maximum*
then *Difference* is how much the peak changed from hour to hour;
*Difference* then *Maximum* is the largest single jump within an hour.

## Tags

A filter. Only series that match are read, which also makes the query faster.

- `meter` = M1: only that meter.
- `meter` = M1, M2: either of them.
- `meter` = M1 and `site` = pune: both must match.

**Filter or group?** Filter to leave series out. Group to see them apart.

## Next

- The same query as JSON, for your own programs: [Querying data](../../api/query/)
- Make year-long charts fast: [Roll-ups](../rollups/)
