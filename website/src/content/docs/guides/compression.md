---
title: Deadband and swinging-door compression
description: Store far fewer points without losing the shape of a signal. What deadband and swinging door do, how to choose, and how to set them, with examples.
---

A sensor read every second mostly repeats itself. An oven at 180 °C sends
180.0, 180.2, 179.9, 180.1 and so on, all day, and none of those small
wobbles tells you anything. A **compression rule** lets KairoX skip the
readings that add nothing, so you store far fewer points and the chart still
looks the same.

You decide how much difference counts as "nothing". That number is the
**deviation**. With no rules, every value is stored.

## Which method do I need?

There are two methods. Look at how the value behaves:

| The value... | For example | Use |
|---|---|---|
| **drifts** up and down | temperature, level, pressure, flow, energy counter | **Swinging door** |
| **jumps**, then stays the same | set point, speed step, valve position in % | **Deadband** |
| is on/off or text | pump running, alarm message, batch ID | Nothing: these are always stored |
| must be kept exactly | billing or legal records, vibration waveforms | Nothing: add no rule for it |

Not sure? Take **swinging door** for anything a sensor measures.

## Deadband

> Store a value only when it has moved more than the deviation since the
> last value I stored.

Think of someone writing down the speed of a machine. They note 60. As long
as it stays at 60 they write nothing. When it changes to 75 they note 75.

Here is a set point read once a minute, with a deviation of 0.5:

![A set point of 60, then 75, then 60 again. Deadband stores 3 of 12 readings.](../../../assets/compression/setpoint-deadband.svg)

Three of the 12 readings are stored. You read them back as **steps**: the
speed is 60 *until* the next stored value says 75.

## Swinging door

> Store a value only when a straight line can no longer follow the curve.

Think of drawing the curve with a ruler. As long as one straight line passes
within the deviation of every reading, you keep going. When it no longer
does, the curve has turned a corner: mark that point and start a new line
there. Only the corners are stored. (The name comes from the picture of two
doors that swing open around the line until it no longer fits between them.)

You read the stored points back by **joining them with straight lines**.
Every skipped reading is within the deviation of that line.

## The same readings, both ways

An oven is steady at 180 °C, heats up to 190 °C in five minutes, and is
steady again. It is read once a minute, 13 readings in all:

| Time | °C | Swinging door | Deadband |
|---|---|---|---|
| 10:00 | 180.0 | **stored** | **stored** |
| 10:01 | 180.2 |  |  |
| 10:02 | 179.9 |  |  |
| 10:03 | 180.1 |  |  |
| 10:04 | 180.0 | **stored** |  |
| 10:05 | 182.0 |  | **stored** |
| 10:06 | 184.1 |  | **stored** |
| 10:07 | 186.0 |  | **stored** |
| 10:08 | 187.9 |  | **stored** |
| 10:09 | 190.0 | **stored** | **stored** |
| 10:10 | 190.2 |  |  |
| 10:11 | 189.9 |  |  |
| 10:12 | 190.1 | **stored** |  |

**Swinging door, deviation 0.5: 4 stored.** The start, the moment the oven
begins to heat, the moment it stops, and the last reading.

![Swinging door stores 10:00, 10:04, 10:09 and 10:12. Lines between them follow the curve.](../../../assets/compression/oven-swinging-door.svg)

**Deadband, deviation 0.5: 6 stored.** Every reading of the rise is more than
0.5 away from the one before, so all of them are stored. Read back as steps,
the rise becomes a staircase.

![Deadband stores 10:00 and every reading from 10:05 to 10:09.](../../../assets/compression/oven-deadband.svg)

So swinging door is better here. With the set point above it is the other
way round: deadband stores 3 values, and swinging door 6, because it needs
a point on both sides of each jump.

## Choose the deviation

The deviation is the largest error you accept, **in the metric's own unit**:
0.5 for a metric in °C means 0.5 °C.

1. **Start with the sensor's accuracy**, from its data sheet. A sensor that
   is accurate to ±0.5 °C cannot really tell 180.0 from 180.3, so a
   deviation of 0.5 loses nothing you could trust.
2. If accuracy is given as a percentage of the range, work it out. A pressure
   sensor of 0 to 10 bar with 0.5 % accuracy: 10 × 0.005 = **0.05 bar**.
3. **Try it** on your own data (below), and lower it if the line is too far
   off for what the data is used for.

These are starting points, not rules:

| Signal | Method | Deviation to try first |
|---|---|---|
| Oven or room temperature | Swinging door | 0.5 °C |
| Tank level, 0 to 100 % | Swinging door | 0.5 % |
| Pressure, 0 to 10 bar | Swinging door | 0.05 bar |
| Energy counter that only counts up | Swinging door | 1 kWh, or the smallest step you report |
| Set point typed by an operator | Deadband | 0 (store every change) |
| Valve position | Deadband | 1 % |

A bigger deviation usually stores less. These are the same 13 oven readings:

| Deviation | Deadband stores | Swinging door stores |
|---|---|---|
| 0 | 13 | 12 |
| 0.5 | 6 | 4 |
| 2.5 | 3 | 4 |

A deviation of **0** is allowed. Deadband then skips only exact repeats, and
swinging door only points exactly on a straight line.

## Store at least every

Stores a value after this long even when nothing has changed. The form
suggests 60 minutes; 0 means no limit.

**Example.** A tank stays at 40 % all night. With no limit you would see one
point in the evening and nothing until morning, and could not tell a quiet
tank from a broken sensor. With 60 minutes you get about one point per hour,
so a longer silence means something is wrong.

:::note[Live charts show the newest reading]
Swinging door has to wait for the next readings before it knows whether a
point is a corner, so the newest reading waits in memory. Charts, **Live
values** and roll-ups add it to the stored points, so it shows at once.

**Example.** A tank fills evenly from 08:00 and it is now 08:40. Only the
08:00 point is stored, but the chart shows two: 08:00 and 08:40. A minute
later it shows 08:00 and 08:41. Exports read stored points only.
:::

## One metric or many

A rule is for one metric, or for every metric that starts with the same
text, written with `*` at the end. When more than one rule fits, an exact
name wins, then the **longest** prefix.

| Rule | Deviation |
|---|---|
| `line1.*` | 1 |
| `line1.oven.*` | 0.5 |
| `line1.oven.temp` | 0.2 |

- `line1.oven.temp` uses 0.2 (its own rule).
- `line1.oven.pressure` uses 0.5 (`line1.oven.*` is longer than `line1.*`).
- `line1.motor.speed` uses 1.
- `line2.oven.temp` has no rule, so every value is stored.

A deviation is in the metric's unit, so be careful with a prefix that covers
both temperatures and pressures: 1 °C is little, 1 bar is a lot.

## Averages of compressed data

A normal average (`avg`) counts every **stored** point the same, however long
the value lasted. After compression that can be wrong.

**Example.** A set point is 60 for the first 50 minutes of an hour and 90 for
the last 10. The true average is 65. Deadband stores just two points in that
hour, 60 and 90:

| Aggregator | Result |
|---|---|
| `avg` | 75, wrong: (60 + 90) / 2 |
| `twa`, steps | 65, right: (60 × 50 + 90 × 10) / 60 |

For compressed metrics use the time-weighted average,
[`twa`](../../reference/aggregators/historian/#twa), and tell it what the value
did between two stored points:

| Rule | Query Explorer: **Time-weighted average** | Roll-up form | Query API |
|---|---|---|---|
| Swinging door | Straight line | `twa (straight lines)` | `twa` |
| Deadband | Steps | `twa (steps)` | `twa` with `"interpolation": "step"` |

`sum` and `count` also work on the stored points only, and have no such
replacement.

## What is always stored

- The first value of a series.
- A value whose quality differs from the one before (good, then bad).
- Text and on/off values.
- Values that arrive out of order.
- Values from imports and roll-ups.

## 1. Try a rule on stored data

Before you turn anything on, see what a rule would do:

1. Open **Assets → Try a rule**.
2. Pick a metric, a time range and optionally tags, a method and a
   deviation in the metric's own unit (for example 0.5 °C).
3. **Try it**: the chart shows the original and the kept points on top of each
   other, with how many points would be stored and the ratio.

**Example.** Pick `line2.oven.temp`, the last day, swinging door, and try
0.5. If the dashed line lies on top of the original, try 1, then 2. Stop at
the last one that is still good enough for what the data is used for. The
same check is `POST /api/v1/compression/preview`.

## 2. Add the rule (new data)

1. Open **Assets → Compression** and fill in the form. For the oven:

   | Field | Value |
   |---|---|
   | Metric or prefix | `line2.oven.temp` |
   | Mode | Swinging door |
   | Deviation | 0.5 |
   | Store at least every | 5 minutes |
   | Note | Sensor accuracy ±0.5 °C |

2. **Add rule**. From now on values written through the API and connectors are
   compressed as they arrive. Imports and roll-ups are stored as they are.

Through the API:

```sh
curl -X POST localhost:8080/api/v1/compression/rules -H 'Content-Type: application/json' \
  -H 'Authorization: Bearer <admin api key>' \
  -d '{"metric": "line2.oven.temp", "mode": "swinging_door", "deviation": 0.5, "max_interval_ms": 300000}'
curl localhost:8080/api/v1/compression          # rules and whether compression is on
curl localhost:8080/api/v1/compression/stats    # received, stored, ratio per metric
```

A rule can only be added by an administrator. In a cluster every server
uses the same rules, and each series is compressed on the server that owns
it, so nothing is compressed twice.

### Read the numbers on the page

| Number | Means | Example |
|---|---|---|
| Received | Values that came in for metrics with a rule, since the server started | 10,000 |
| Stored | How many of them were stored | 500 |
| Ratio | Received for each one stored | 20 : 1, so 95 % less to store |
| Held in memory | Newest values still waiting for swinging door to decide | 1 per active series at most |

A ratio near 1 : 1 means the rule skips almost nothing: the deviation is
smaller than the noise of the signal.

## 3. Compress data already stored

New rules only apply to new values. To shrink what is already stored:

1. On **Assets → Compression**, find **Compress existing data**.
2. Pick the rule and the date range.
3. **Count first** runs a dry run: how many points would be deleted and how
   many kept.
4. **Compress** runs it for real, as a background job (also listed under
   **Jobs**).

**Example.** For the 13 oven readings above with swinging door and 0.5,
**Count first** answers *Would delete 9 of 13 points; 4 kept.*

Deleted points cannot be brought back, so take a
[database snapshot](../../api/jobs/#database-snapshots) first if you are not
sure. It deletes only points that lie **between two kept points**, and never a
kept one, so stopping the job early (or a server restart) leaves the data
partly compressed, never with a gap. The newest 10 minutes are left alone,
because live values may still arrive there. Cassandra frees the disk space
when it compacts the deletions, after `gc_grace_seconds` (10 days by
default).

Through the API it is a job of type `compress`:

```json
POST /api/v1/jobs
{ "type": "compress", "metrics": ["line2.oven.*"], "start": 1700000000000, "end": 1702592000000,
  "rule": { "metric": "line2.oven.*", "mode": "swinging_door", "deviation": 0.5 },
  "dry_run": true }
```

## Settings

**Settings → Compression**, or the config file:

```toml
[compression]
enabled = true        # off: every value is stored, rules are kept
hold_secs = 300       # longest a swinging-door value waits in memory before it is stored
max_series = 1000000  # series compressed at once; values of more series are stored as they come
```

Swinging door holds the newest value of each series in memory until the next
one decides whether it is a corner; queries on every server of a cluster
include it. When a series sends nothing new for
`hold_secs`, its held value is stored. A clean stop stores every held value;
a crash loses at most the newest value of each series.

## Not the same as storage compression

KairoX also packs data tightly on disk. The two are easy to mix up:

| | Storage compression | Deadband / swinging door |
|---|---|---|
| What it does | Packs every stored point tightly on disk | Decides which points are stored at all |
| Loses anything? | No | Values within the deviation you set |
| On by default? | Always on | Does nothing until you add a rule |
| Where | Cassandra, and [Jobs → Compress history](../../api/jobs/#compress-stored-history) | **Assets → Compression** |

## When the disk fills up

**Cluster → Storage** warns when a server's disk is over 80% full and
offers the two ways out: add a storage node (see
[Scale to N nodes](../../install/scale/)) or compress existing data.
