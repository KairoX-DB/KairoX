---
title: "Test report: late values in roll-ups"
description: "A data logger is offline for a week, then sends 604,800 readings. With the switch on, all 168 hourly values are right about a minute later. With the script to repeat it."
template: splash
---

**Result: with [Recalculate after late values](../../guides/rollups/#values-that-arrive-late)
on, every finished roll-up value was right, 903 of 903, about 70 seconds after
the last change.** That held after a week of late readings, after 1,705 random
uploads, corrections and deletes, and after KairoX was killed three times during an
upload.

| Test | Finished values checked | Wrong or missing | Right after |
|---|--:|--:|--:|
| A logger is offline for 7 days, then sends 604,800 readings | 168 hours, 7 days | 0 | 72 s |
| The same, with the switch **off** (the default) | 168 hours | 168 | never |
| 968 late uploads, 537 corrections and 200 deletes over 30 days | 533 hours, 90 days | 0 | 68 s |
| 100 hours uploaded, KairoX killed 3 times meanwhile | 100 hours, 5 days | 0 | 70 s |

60 of those seconds are a wait on purpose: KairoX calculates once the changes
have stopped for a minute. Calculating the 168 hours took 0.8 seconds, in one
go.

*Run on 29 December 2026 with
[`tests/bench/late_rollups.py`](https://github.com/KairoX-DB/KairoX/blob/main/tests/bench/late_rollups.py).
The complete output is in
[`tests/bench/results/2026-12-29-late-rollups.txt`](https://github.com/KairoX-DB/KairoX/blob/main/tests/bench/results/2026-12-29-late-rollups.txt).*

## With Cassandra killed too

On 30 December 2026 we ran the test twice more, after KairoX learned to
[write readings again when Cassandra crashes](../crash-test/). In the second run
Cassandra was killed instead of KairoX, three times, each time right after it had
confirmed an upload. All 1,858 values were right.

| Run | Finished values checked | Wrong or missing | Right after |
|---|--:|--:|--:|
| KairoX killed 3 times | 913 | 0 | 66 to 73 s |
| Cassandra killed 3 times (`--seed 2`) | 945 | 0 | 64 to 70 s |

Both ran at the same time on one machine, each with its own Cassandra (1.5 GB
heap). The complete output is in
[`tests/bench/results/2026-12-30-late-rollups.txt`](https://github.com/KairoX-DB/KairoX/blob/main/tests/bench/results/2026-12-30-late-rollups.txt).

## Setup

| | |
|---|---|
| Machine | One cloud virtual machine: 4 vCPU (Intel Xeon, 2.3 GHz), 16 GB RAM. It ran KairoX, Cassandra and the script together |
| KairoX | A release build of the source with this feature, before it was in a release |
| Cassandra | 5.0, one node in Docker, 3 GB heap |
| Roll-ups | The sum per hour and per day in the time zone `Asia/Kolkata`, grouped by logger |

**The check.** The script keeps a copy of every reading it sends, changes or
deletes. It calculates each hourly and daily sum from that copy and compares it
with what KairoX stores. Values that should not be there count as wrong too. Only
finished hours and days are compared.

**The crash.** `kill -9` gives KairoX no chance to save anything. The script only
counts readings that KairoX had confirmed.

## Repeat it yourself

You need KairoX with this feature, Python 3.9 or newer, and a test
installation: the script writes the metrics `late.*` and deletes them at the end.
It takes about 6 minutes.

```sh
curl -LO https://raw.githubusercontent.com/KairoX-DB/KairoX/main/tests/bench/late_rollups.py
sudo python3 late_rollups.py --password 'your admin password' \
  --kill "docker kill kairox-kairox-1" --start "docker start kairox-kairox-1"
```

To kill Cassandra instead, name its container in `--kill` and `--start`. The
output still says "KairoX is killed" then.

Another `--seed` makes other random changes. Leave out `--kill` and `--start` to
skip the crashes.

## Limits of this test

- One server. A cluster uses the same code, but this test did not run on one.
- Small: one to three loggers. To calculate an hour again, KairoX reads that hour
  of every series of the metric, so metrics with thousands of series take longer.
- It checks sums. A test in the source code does the same with other
  aggregators (average, percentile, time-weighted average and more).
- It does not measure what the switch costs while readings are written.
