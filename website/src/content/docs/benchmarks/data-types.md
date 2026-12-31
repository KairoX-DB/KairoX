---
title: "Test report: arrays, mixed types and type locks"
description: "Two KairoX servers and a real Cassandra: 22 checks of arrays, metrics with several types and type locks, all passed. With the script to repeat it."
template: splash
---

**Result: all 22 checks passed** on two KairoX servers with a real Cassandra. Writes
and queries of normal numbers are as fast as before. The first write to a new metric
takes about 10% longer.

*Run on 31 December 2026 with a build of the change before its release. The change is
listed in the [changelog](https://github.com/KairoX-DB/KairoX/blob/main/CHANGELOG.md).
The complete output is in
[`tests/bench/results/2026-12-31-data-types.txt`](https://github.com/KairoX-DB/KairoX/blob/main/tests/bench/results/2026-12-31-data-types.txt).*

## What was checked

| | What we did | Result |
|---|---|---|
| **Update** | Wrote data with the older version, started the new one on it | Metrics with one type give the same answers as before |
| **Mixed types** | Sent 10, `"ERROR"` and 11 to one metric, with the older and with the new version | Average 10.5, sum 21, two numbers and one string counted apart |
| **Correction** | Replaced a wrong 999 by `"SENSOR FAULT"` | The 999 is out of the average |
| **Arrays** | Wrote 65,536 numbers as one value, read them from the other server | Every number came back unchanged |
| **Wrong arrays** | Empty, a list of lists, text inside, one number too many | All four refused |
| **Lock** | Locked a metric on one server, sent a string to the other right after | Refused, and the good values of the request were saved |
| **Lock with data** | Tried to lock a metric that holds data | Refused |
| **Race** | 100 times: a lock on one server and a string to the other at the same moment | One of the two won each time: the lock 85 times, the string 15 times. Never both |
| **Cassandra stopped** | Killed one KairoX server and started it again without Cassandra | Its locks still held, new metrics were accepted, a new lock was refused |
| **Delete** | Deleted a locked metric | The lock is gone on both servers |

The test found a fault before it passed: with Cassandra, a metric that held data
could still be locked. The tests without Cassandra had not shown it. It is fixed, and
the test of all storage backends now covers it.

## Speed

The same work on the version before the change and on the new one, taking turns,
three rounds each. The table shows the fastest run.

| Work | Before | After |
|---|--:|--:|
| Write 1,000,000 numbers to 1,000 metrics | 8.77 s | 8.46 s |
| First write to 50,000 new metrics | 4.01 s | 4.41 s |
| Hourly average of 1,000 metrics | 1.16 s | 1.20 s |

The first and last row differ by less than such a small test can tell apart. New
metrics take longer because a server looks once whether a metric it has not seen is
locked.

## Setup

One cloud virtual machine with 4 vCPU and 16 GB RAM ran both KairoX servers,
Cassandra 5.0.7 (one node in Docker, 2 GB heap) and the script.

## Repeat it yourself

You need two KairoX programs, one before and one after the change
([build from source](../../install/from-source/)), Python 3.9 or newer and Docker. The
script starts and stops the KairoX servers itself, and it stops Cassandra once. **Use
a test machine.** It takes about 2 minutes.

```sh
docker run -d --name types-cassandra --network host \
  -e CASSANDRA_DC=dc_write -e CASSANDRA_ENDPOINT_SNITCH=GossipingPropertyFileSnitch \
  cassandra:5.0.7
curl -LO https://raw.githubusercontent.com/KairoX-DB/KairoX/main/tests/bench/data_types.py
python3 data_types.py ./kairox-new ./kairox-old types-cassandra
```

For the speed table, add `--speed 3` to the last line. That takes about 10 minutes.

## Limits of this test

- Both servers ran on one machine, so their connection never failed or slowed down.
- One Cassandra node, not several.
- The speed test sent numbers only. It says nothing about large arrays.
