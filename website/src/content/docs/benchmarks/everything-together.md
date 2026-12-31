---
title: "Test report: everything together"
description: "Readings, roll-ups, events, alarms and searches at the same time, while every part is killed in turn. Nothing lost, two faults found and fixed. With the scripts to repeat it."
template: splash
---

**Result: with everything running at once and every part killed in turn, all
readings, events and alarm steps that KairoX had accepted were there
afterwards.** The first runs found two faults, which are fixed. The
numbers below are from the fixed version.

| Compared at the end | One server, 4 crashes | Two servers, 4 crashes | Missing, wrong or double |
|---|--:|--:|--:|
| Readings | 480,400 | 600,400 | **0** |
| Late readings and corrections | 60,452 | 64,879 | **0** |
| Hours of a roll-up that [follows late values](../../guides/rollups/#values-that-arrive-late) | 48 | 48 | **0** |
| Events, searched by time and by source | 31,187 | 39,000 | **0** |
| The same events as readings | 31,187 | 39,000 | **0** |
| Alarm steps | 5,080 | 5,370 | **0** |
| Open alarms | 33 | 33 | **0** |

On one server we killed the Events add-on, KairoX, Cassandra and the OPC UA
connector. On two servers we killed the add-on on the first, KairoX on the
second, Cassandra on the first, and then the whole second server.

*Run on 31 December 2026 with builds before their release. All output is in
[`tests/bench/results/2026-12-31-everything-together.txt`](https://github.com/KairoX-DB/KairoX/blob/main/tests/bench/results/2026-12-31-everything-together.txt), and of the second test below in
[`2026-12-31-everything-with-data-types.txt`](https://github.com/KairoX-DB/KairoX/blob/main/tests/bench/results/2026-12-31-everything-with-data-types.txt).*

## The faults we found

### A correction could lose against the older value

In the first run, 1 of 48 hours of the roll-up was wrong. The roll-up had
calculated correctly, but one **reading** still had its old value although a
correction had been accepted later.

There were two causes, both also in KairoX 1.1.0:

- KairoX wrote several blocks from its log at the same time. After an outage, an
  older block could arrive after a newer one.
- Two values for the same moment in one block were equally new for Cassandra,
  which then kept the larger one.

A second test sends 20,000 readings again and again with newer values while
Cassandra is off for 8 seconds:

| Version | Result |
|---|---|
| 1.1.0 | 5,700 of 20,000 readings kept an old value (one run) |
| Before the fix | 3,600 and 5,800 in two runs, other runs were right |
| With the fix | none in 18 runs |

Only values sent more than once for the same moment were affected. New readings
were not.

### Right passwords were refused after a restart

When KairoX and Cassandra started together, KairoX answered right passwords and
API keys with `401` for about 30 seconds, because it had not read them from the
database yet. A sender that takes `401` as final gives up and its readings are
lost. KairoX 1.1.0 does this too.

Now the answer is `503`, "try again", until the users and keys are read. We
killed both programs and started them again: `503` for 23 seconds, while
Cassandra started, and then every request worked.

## Half an hour of normal work

One server, 1,000 readings, 130 events and about 23 alarm steps per second, late
readings and corrections, and about 8 searches per second, for 30 minutes
without crashes. No request failed or had to be sent again. All 1,800,200
readings, 425,950 late readings and corrections, 234,013 events and 40,540 alarm
steps were there afterwards, with 50 of 50 roll-up hours right.

| Request | Number | Middle | 95 % faster than | Slowest |
|---|--:|--:|--:|--:|
| Send 50 readings | 36,004 | 3 ms | 10 ms | 0.27 s |
| Send 13 events | 18,001 | 6 ms | 83 ms | 0.32 s |
| Send alarm steps | 8,108 | 6 ms | 95 ms | 0.33 s |
| Search the events of one source | 3,656 | 9 ms | 16 ms | 0.12 s |
| List the open alarms | 3,656 | 4 ms | 8 ms | 0.12 s |
| Every reading of one sensor, last minute | 3,656 | 7 ms | 107 ms | 0.19 s |
| Average of 40 sensors over 10 minutes, up to 600,000 readings | 3,656 | 0.55 s | 0.69 s | 0.91 s |
| Correct 5 readings | 857 | 0.35 s | 0.92 s | 1.33 s |

The server used 2 to 2.4 of the 4 processor cores, and 0.15 at rest. We think
most of it was for the averages of 40 sensors, but did not measure the parts.

## OPC UA alarms at the same time

We ran the [OPC UA alarm test](../opcua-alarms/) while the load above was
running on the same server. It kills the connector, KairoX, the add-on and
Cassandra, and restarts the OPC UA server.

| What we did | Alarm steps to compare | Missing | Open alarms right |
|---|--:|--:|---|
| Nothing, alarms just arrive | 27 | **0** | Yes |
| Killed the connector for 8 seconds | 8 | **0** | Yes |
| Killed KairoX for 10 seconds | 32 | **0** | Yes |
| Killed the Events add-on for 10 seconds | 34 | **0** | Yes |
| Killed Cassandra for 10 seconds, plus its start | 51 | **0** | Yes |
| Restarted the OPC UA server | 16 | **0** | Yes |

Two runs with earlier builds compared 210 and 190 steps, also with none missing.

The connector also recorded process values during the four crashes on one
server. KairoX, the add-on and Cassandra left no gap. While the connector itself
was killed there are no values for up to 11 seconds: the 8 seconds it was off,
its start, and the last second before. The connector marks such a gap with a
reading of quality "bad".

## Events: gRPC, moving them, and a lost disk

| Test | Result |
|---|---|
| Send 5,000 events twice over gRPC | Each stored once, all details right. Writing to another stream was refused |
| Export 9,000 events and 399 alarm steps from the cluster, import them into the other KairoX, twice | The same events and the same 134 open alarms on both sides, also after the second import |
| Both databases stop answering for 40 seconds, then the first server's add-on loses its disk | 5,252 events sent, none missing or double: the second server had a copy of the 3,952 that were waiting. Until the databases were back, a search with `"partial": true` found all 3,952. The slowest answer took 3 seconds |

## Again with the new data types

The next release also has [arrays, metrics with several types and type
locks](../../guides/data-types/). We added them to the same build
([pull request 115](https://github.com/KairoX-DB/KairoX/pull/115)) and tested
again.

**While every part was killed in turn,** a second script sent arrays, a metric
that gets numbers, words and true/false, a metric locked to numbers, and late
readings with a word among them. Half of the requests to the locked metric had
one wrong value.

| Compared at the end | One server, 3 crashes | Two servers, 3 crashes | Missing, wrong or too many |
|---|--:|--:|--:|
| Arrays of 1 to 200 numbers | 40,160 | 53,600 | **0** |
| Values of the metric with several types | 41,920 | 59,680 | **0** |
| Good values of the locked metric | 41,920 | 60,480 | **0** |
| Late readings with words among them | 23,108 | 33,378 | **0** |
| Requests with a wrong value for the locked metric | 131 | 189 | **0** let through |
| Hours of the roll-up over the late readings | 168 | 217 | **0** |

Then the script compressed the history, exported all four metrics, deleted
them and imported them again. After each step every value was the same as
before.

| Test | Result |
|---|---|
| Upgrade two servers from 1.1.0, one after the other, while readings arrive | 49,150 readings, none missing. Readings, users, keys, schedules and notes from before were all kept. One server took 12 to 13 seconds |
| Send arrays while one server still has 1.1.0 | The old server left them out of its answers. After its upgrade both servers returned all of them |
| Lock a metric while one server still has 1.1.0 | Refused with `503`, nothing changed |
| [OPC UA connector](../../connectors/opc-ua/) with one variable whose metric is locked to the wrong type | Its 16 readings were dropped, and the connector's status says why. The other 9 variables were recorded as before |
| Grafana with the [KairoX data source](../../connectors/grafana/) | The average is right, numbers and words arrive as two series, an array as text |
| Everything at once with 4 crashes, as in the first table | One server: 480,400 readings, 63,643 late ones, 31,213 events, 5,120 alarm steps. Two servers: 600,400, 62,440, 38,207 and 5,390. Nothing missing, wrong or double, and all 48 and 47 roll-up hours right |
| OPC UA alarms at the same time | 176 alarm steps to compare, none missing, while 840,400 readings and 54,613 events arrived on the same server, also none missing |
| 15 minutes of normal work | 900,200 readings, 224,076 late ones and corrections, 117,013 events, 20,425 alarm steps: none missing, and no request failed |
| gRPC, and moving data to another KairoX | 5,000 events sent twice over gRPC, each stored once. 9,000 events and 399 alarm steps exported and imported twice, the same on both sides. One export with 4,000 values of all types and 1,000 events, also the same |
| Write speed without and with the new types | 442,500 and 442,100 readings per second into Cassandra, middle of 4 runs each: no difference |

**To know:** Compress history leaves hours with arrays or with several types as
they are. The 40,320 values of the locked metric took 8.6 times less space, the
other three metrics did not shrink. A [lock](../../guides/data-types/#lock-a-metric-to-one-type)
therefore also saves disk space when a sender sometimes sends another type.

## Upgrade, installation and import

| Test | Result |
|---|---|
| Upgrade one server from 1.1.0 | A month of 430,350 readings, 141 roll-up values, users, access rules, API keys, schedules and notes were all kept |
| Upgrade two servers from 1.1.0, one after the other, while readings arrive | Twice: 50,800 and 38,900 readings, none missing. The second time we also checked readings, users, keys, schedules and notes from before: all kept. One server took 9 to 35 seconds |
| [Delete a metric and use it again](../deleted-metric/) on two servers | Right on both servers, 20 of 20 metrics in each of 4 cases |
| Install the Events add-on from the KairoX page | Worked on all three servers in 2 to 4 seconds. The program was already on the server, so this has no download time |
| Import from a KairosDB 1.3 server | All 439,407 number readings identical. One text value was skipped and listed in the job summary, as [documented](../../api/jobs/) |

## Write speed

Pull request 114 adds a small read to each write. We compared builds with and
without it, 4 runs each in turn, one server, everything on the same machine:

| | Without | With |
|---|--:|--:|
| 16 million readings, 500 per request: all in Cassandra after | 32.7 to 35.7 s | 34.3 to 40.5 s |
| Readings per second into Cassandra, middle of 4 runs | 463,600 | 456,100 |
| 500,000 readings, 10 per request | 13.8 to 15.9 s | 14.2 to 15.4 s |

The middle values are 2 % apart, less than the runs differ among themselves.

## What to know

- **Searches can fail while a server is down.** With one copy of the data on two
  servers, a search that needs the missing server answers an error. Everything
  accepted was there once the server was back.
- **Requests can fail during a crash.** The test sends a request again when
  there was no answer, and counts what KairoX accepted.

## Setup

| | |
|---|---|
| Machine | One cloud virtual machine with 4 vCPU (Intel Xeon, 2.1 GHz) and 16 GB RAM |
| Servers | Three simulated servers on it, each with its own Docker, network address and 6 GB of memory: one alone, two as a cluster with one copy of the data. Cassandra 5.0.9 |
| KairoX | Main branch of 31 December 2026 (f947eaf) with pull requests [110](https://github.com/KairoX-DB/KairoX/pull/110), [111](https://github.com/KairoX-DB/KairoX/pull/111) and [114](https://github.com/KairoX-DB/KairoX/pull/114) |
| New data types | The same plus [pull request 115](https://github.com/KairoX-DB/KairoX/pull/115) (8114755), in the section above |
| Events add-on | [Pull request 8](https://github.com/KairoX-DB/Kairox-Events/pull/8) (d26ae25) |
| OPC UA connector | Main branch (a656829) |
| OPC UA server | Microsoft's simulator [opc-plc](https://github.com/Azure-Samples/iot-edge-opc-plc) |
| Load in the crash tests | Per second: 2,000 readings, 130 events, about 20 alarm steps and 260 late readings or corrections, plus searches |
| Kill | `docker kill`, 8 seconds later `docker start` |

**Limits.** All servers shared one machine, so a crash is a killed program or a
killed simulated server, not a power cut. For power cuts see the
[crash test](../crash-test/). The longest run was 30 minutes, not a full day. A 24-hour run
of the Events add-on is a test of its own. The upgrade of one
server, the KairosDB import and the checks of gRPC, export and a lost disk were
done with earlier builds, before all pull requests were in. The
KairoX image was the 1.1.0 image with the new program inside, not one from the
release build.

## Repeat it yourself

You need a Linux machine with Docker and Python 3.9 or newer, KairoX and the
[Events add-on](../../guides/events/). **Do not use a production server:** the
scripts kill what you name and leave their data behind.

```sh
git clone https://github.com/KairoX-DB/KairoX && cd KairoX
export KAIROX_ADMIN_PASSWORD='your admin password'

# 1. Everything at once with three crashes, about 5 minutes
python3 tests/bench/everything_together.py --seconds 240 \
  --crash "docker kill kairox-events;docker start kairox-events" \
  --crash "docker kill kairox-kairox-1;docker start kairox-kairox-1" \
  --crash "docker kill kairox-cassandra-1;docker start kairox-cassandra-1"

# 2. Half an hour without crashes
python3 tests/bench/everything_together.py --seconds 1800 --readings 1000

# 3. The newest value must win
python3 tests/bench/newest_value.py \
  --kill "docker kill kairox-cassandra-1" --start "docker start kairox-cassandra-1"

# 4. The new data types with two crashes, about 4 minutes
python3 tests/bench/types_together.py \
  --crash "docker kill kairox-kairox-1;docker start kairox-kairox-1" \
  --crash "docker kill kairox-cassandra-1;docker start kairox-cassandra-1"

# 5. Move events to a second KairoX
python3 tests/bench/events_extra.py move --to http://server2:8080 --to-password 'its password'
```

`docker ps` shows the names of your containers. For a cluster, give `--url` once
for each server and put `ssh` into the crash commands. The third script can pass
with 1.1.0 too, because the fault does not show every time. `events_extra.py`
also has the gRPC check, and
[`lost-disk-test.py`](https://github.com/KairoX-DB/Kairox-Events/blob/main/scripts/lost-disk-test.py)
of the Events add-on repeats the lost disk.
