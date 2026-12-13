---
title: Deadband and swinging-door compression
description: Store fewer points without losing the shape of a signal, for new data as it arrives and for data already stored.
---

Process signals are often sampled far more often than they change: a tank
level polled every second that moves once a minute. KairoX can drop the
values that add nothing, within an error band you choose per metric, the way
plant historians do.

There are two kinds of compression, and they are easy to mix up:

| | Storage compression | Deadband / swinging door |
|---|---|---|
| What it does | Packs every stored point tightly on disk (Cassandra's LZ4 block compression) | Decides which points are stored at all |
| Loses anything? | No | Values inside the band you set (by design) |
| On by default? | Always on | Switched on, but **does nothing until you add a rule** |
| Where | Cassandra | **Assets → Compression** |

## The two methods

**Deadband** keeps a value when it moves more than `deviation` away from
the last kept value. Simple and predictable; right for slow signals, set
points and anything you read as "the value now".

**Swinging door** keeps the corners of the curve: it drops a value when a
straight line between the kept points would pass within `deviation` of it.
It stores ramps with two points instead of hundreds, and a chart drawn from
the kept points stays within the band everywhere. Right for trends and
analysis.

Both keep the first value of a series, a value whose quality differs from
the one before, and, with `max_interval_ms`, at least one value per interval
even when nothing moves (so a flat signal still shows it is alive). Text,
booleans and values that arrive out of order are always stored.

## 1. Try a rule on stored data

Before you turn anything on, see what a rule would do:

1. Open **Assets → Try a rule**.
2. Pick a metric, a time range and optionally tags, a method and a
   deviation in the metric's own unit (for example 0.5 °C).
3. **Try it**: the chart shows the original and the kept points on top of each
   other, with how many points would be stored and the ratio.

Change the deviation until the kept line is close enough for what the data
is used for. The same check is `POST /api/v1/compression/preview`.

## 2. Add the rule (new data)

1. Open **Assets → Compression** and fill in the form: metric (or a prefix
   such as `plant1.*`, which covers every metric under it; the longest match
   wins), method, deviation and *store at least every*.
2. **Save**. From now on values written through the API and connectors are
   compressed as they arrive. Imports and roll-ups are stored as they are.

The page shows received and stored counts and the ratio, overall and per
rule. Through the API:

```sh
curl -X POST localhost:8080/api/v1/compression/rules -H 'Content-Type: application/json' \
  -H 'Authorization: Bearer <admin api key>' \
  -d '{"metric": "line2.oven.temp", "mode": "swinging_door", "deviation": 0.5, "max_interval_ms": 3600000}'
curl localhost:8080/api/v1/compression          # rules and whether compression is on
curl localhost:8080/api/v1/compression/stats    # received, stored, ratio per metric
```

A rule can only be added by an administrator. In a cluster every server
uses the same rules, and each series is compressed on the server that owns
it, so nothing is compressed twice.

## 3. Compress data already stored

New rules only apply to new values. To shrink what is already stored:

1. On **Assets → Compression**, find **Compress existing data**.
2. Pick the rule and the date range.
3. **Count first** runs a dry run: how many points would be deleted and how
   many kept.
4. **Compress** runs it for real, as a background job (also listed under
   **Jobs**).

It deletes only points that lie **between two kept points**, and never a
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

Swinging door holds the last value of each series in memory until the next
one decides whether it is a corner. A clean stop stores every held value;
`hold_secs` caps how long one can wait.

## When the disk fills up

**Cluster → Storage** warns when a server's disk is over 80% full and
offers the two ways out: add a storage node (see
[Scale to N nodes](../../install/scale/)) or compress existing data.
