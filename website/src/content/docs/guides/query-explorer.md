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
into **one line**. Raw, that line jumps between the meters; with an aggregator
you choose how the meters are [combined](#across-series).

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

To choose how several series are combined, see
[Across series](#across-series). Every aggregator has a worked example in the
[reference](../../reference/aggregators/).

**Slot time zone** decides where a day or an hour starts. In UTC, a daily
average for a plant in India runs from 5:30 to 5:30. Choose
`Asia/Kolkata (+05:30)` and it runs from midnight to midnight. Type a city, a
country, a short name or a difference: `kolkata`, `India`, `IST` or `+5:30`.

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

## Across series

Aggregators work along time, on each series. When a line covers several
series, **Across series** says how they become one. The section appears once
there is an aggregator with a time slot.

**Average, every 1 hour**, no group, and three choices across series:

| Time | M1 | M2 | Minimum | Maximum | Sum |
|---|---|---|---|---|---|
| 10:00 | 50 | 10 | 10 | 50 | **60** |
| 11:00 | 80 | 20 | 20 | 80 | **100** |

*Sum* is the total power of the plant, in kW. **Off** mixes all readings
first: a sum would then add up six readings and say 180.

The box **Series per slot** under the chart says how many meters took part. If
one sent nothing in a time slot, it reads **Some series missing**.

More examples and diagrams:
[Per series and across series](../across-series/).

## Tags

A filter. Only series that match are read, which also makes the query faster.

- `meter` = M1: only that meter.
- `meter` = M1, M2: either of them.
- `meter` = M1 and `site` = pune: both must match.

**Filter or group?** Filter to leave series out. Group to see them apart.

## Reading the chart

Each line has its name in the list next to the chart (below it when there are
few lines). The list shows only what differs: grouped by `meter`, the names
are `M1` and `M2`.

- Move over the chart: the time shows at the foot of the cursor line, and the
  list shows the value of every line at that time.
- Point at a name to bring out its line.
- Click a name to hide its line, and again to show it. **only** shows that
  line alone; **Show all** brings the others back.
- With more than 12 lines, type in **Find a line** to shorten the list.

## Query time and response time

Above the chart are two times:

| Time | What it covers |
|---|---|
| **Query time** | The work on the server: reading the points and running the aggregators |
| **Response time** | What you wait, from pressing **Run query** until the result is on the screen: the query, sending the points, reading them in the browser and drawing the chart |

Point at the response time to see its parts. A long response with a short
query time means that many points travel to the browser: add an aggregator,
such as *Average, every 1 hour*, to send fewer.

## Next

- The same query as JSON, for your own programs: [Querying data](../../api/query/)
- Make year-long charts fast: [Roll-ups](../rollups/)
