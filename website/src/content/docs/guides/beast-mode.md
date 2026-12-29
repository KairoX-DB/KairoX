---
title: Beast mode
description: Let long queries use every CPU core, one after the other. How to turn it on and off, what changes, and when to use it.
---

A chart over four years can read tens of millions of values. **Beast mode**
lets such a long query use every CPU core of the server. When several long
queries arrive together, they wait in line and run one at a time, so they do
not slow each other down or block short queries.

It is **off** by default; the [installer](../../install/one-step/) asks. The answers are the same either way.

## Turn it on

You need to be an administrator.

1. Open **Settings → Performance**.
2. Click the **Beast mode** switch. A popup says what will happen on this
   server.
3. Click **Turn on**. It works at once, without a restart.

![The popup: uses all 4 CPU cores, long queries wait in line, short queries do not wait in that line. Buttons: Not now and Turn on.](../../../assets/beast-mode/popup.png)

While it is on, the **Overview** page shows a **Beast mode** label. When long
queries are waiting, the label also says how many.

![The Overview page with the Beast mode label next to its title.](../../../assets/beast-mode/overview.png)

The popup shows how many cores KairoX may use on this server. It counts them
when it starts, so restart KairoX after you add or remove cores. In a container
with a CPU limit, it counts the limit, not the whole machine.

### In a cluster

One switch is enough. Turn beast mode on or off on any server, and every server
of the cluster follows within about 30 seconds. The popup says how many servers
will change. Each server has its own line of long queries, so a cluster of
three can run three long queries at once, one on each server.

## Turn it off

Open **Settings → Performance** and click the switch again. There is no
popup. Queries that are already running or waiting finish as they started.

## What happens

| | Off (default) | On |
|---|---|---|
| A long query | unpacks history on one core at a time | unpacks history on every core |
| CPU use | leaves room for other work | can reach 100% while a long query runs |
| Several long queries | run side by side and share the CPU | run one at a time, in the order they came |
| Short queries meanwhile | can be refused when long queries hold every place | do not wait for the long ones |
| Roll-ups | one core at a time | one core at a time |

**Example.** Eight people open a four-year chart at the same moment, on a
server with 4 cores that also runs Cassandra. Each chart reads 79 million
values.

| | Off | On |
|---|---|---|
| One chart on its own | 1.6 s | 1.4 s |
| First of the eight charts | 8.9 s | 1.6 s |
| Last of the eight charts | 9.0 s | 11.9 s |
| Small charts opened meanwhile | typically 8.7 s | typically 0.07 s |

The [test report](../../benchmarks/long-range/) has the hardware, the script and
the steps to repeat this.

So the first people get their chart much sooner, the last one waits a little
longer, and everyday dashboards keep working.

## Which queries are long?

A query is long once it has read more than 2 million values. You do not mark
it yourself: KairoX starts every query normally, and moves it to the line of
long queries when it passes that number.

This works for queries that aggregate over time first, such as an average
per day, which is what charts over long ranges do. Queries that
[collect their points first](../../architecture/storage/#compressed-point-blocks)
are not sped up and do not join the line.

## When a long query waits too long

A long query waits up to 60 seconds for its turn. After that it gets
`503` with `too many long queries are waiting; retry shortly`. Change the time
with **Long query wait limit** on the same page. Grafana has a time limit of its
own; raise that too if you raise this one.

## Should I turn it on?

- **Yes**, if people open charts over months or years, and the server has CPU
  to spare.
- **Not needed**, if your charts mostly show the last hours or days. Those
  are fast already.
- **Take care**, if Cassandra or other programs run on the same machine. They
  compete for the same cores while a long query runs.

It helps most with history packed by the
[Compress history job](../../architecture/storage/#compressed-point-blocks),
which new installations run [once a day](../../api/jobs/#compress-new-history-every-day).
Readings that are not packed yet are limited by how fast Cassandra hands them
out, not by the CPU. The same goes for a while after you pack a large amount of old
history at once, [until Cassandra has cleaned up the old rows](../../architecture/storage/#compressed-point-blocks).

## In the config file

```toml
[performance]
beast_mode = true            # default false
long_query_wait_secs = 60    # how long a long query waits for its turn
```

These two settings are [the same on every server](../../reference/configuration/#cluster-wide-settings)
of a cluster. A change made on the Settings page wins over the file. `/metrics` has
[`kairox_beast_mode` and `kairox_long_queries_waiting`](../../api/monitoring/).
