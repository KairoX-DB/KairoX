---
title: "Test report: crashing Cassandra while readings arrive"
description: "Cassandra crashed 12 times on two servers while readings arrived: none of 24,614 lost. Also what a power cut does, with the scripts to repeat it."
template: splash
---

**Result: none of 24,614 readings was lost when we crashed Cassandra 12 times
while they were arriving.** The same test with KairoX 1.1.0 lost 12 of 4,766
readings in 3 crashes. A power cut is different: with the default setting some
readings were lost, with `confirm_hold_secs = 10` none.

| Two servers, one copy of the data | Crashes | Readings answered as saved | Lost |
|---|--:|--:|--:|
| KairoX 1.1.0 | 3 | 4,766 | **12** |
| New version on the first server only | 4 | 8,760 | **11** |
| New version on both, 20 seconds | 6 | 12,517 | **0** |
| New version on both, 1 second (the default) | 6 | 12,097 | **0** |

The 11 readings in the second row were all handled by the server that still ran
1.1.0. Servers share incoming readings, so **every KairoX server needs the new
version**.

*Run on 30 December 2026 with a build of the change before its release. The
change is listed under "Unreleased" or the next version in the
[changelog](https://github.com/KairoX-DB/KairoX/blob/main/CHANGELOG.md). All
numbers are in
[`tests/bench/results/2026-12-30-crash.txt`](https://github.com/KairoX-DB/KairoX/blob/main/tests/bench/results/2026-12-30-crash.txt).*

## Why readings were lost

Cassandra answers "saved" a moment before a row is safe on its disk. We checked
this without KairoX, writing rows straight into Cassandra 5.0.9:

| When Cassandra was killed | Copies | Rows confirmed per round | Rows lost per round |
|---|--:|--:|--:|
| Not at all, or stopped normally | 1 | 22,729 and 24,022 | 0 |
| While rows were arriving | 1 | 20,620 to 26,577 | 54, 247, 178 |
| Right after the last row | 1 | 20,373 to 25,440 | 38, 0, 103 |
| While rows were arriving | 2 | 21,853 to 27,573 | 0, 0, 0 |
| 1 second after the last row | 1 | 21,069 to 21,994 | 0, 0, 0 |

The oldest lost row had been confirmed 87 ms before the last one. KairoX 1.1.0
trusted that answer and dropped its own copy at once.

**What changed.** KairoX keeps its own copy for one more second and writes the
readings again when a Cassandra server restarted. The sender does not wait for
this. [How it works](../../architecture/wal/#when-cassandra-crashes).

## Power cuts

Cassandra puts its log on the disk every 10 seconds, so a power cut can take
more than a crash. We simulated it on one machine that ran both KairoX and
Cassandra:

| `confirm_hold_secs` | Cassandra writes its log to disk | Cuts | Lost per cut | Age of the lost readings |
|--:|---|--:|--:|---|
| 1 (default) | every 10 s (default) | 4 | 1,231, 308, 2,512, 0 | 1.1 to 8.3 s |
| 10 | every 10 s (default) | 4 | 0, 0, 0, 0 | |
| 1 | every 2 s | 5 | 0, 0, 0, 0, 0 | |

About 300 to 370 readings arrived per second. If you keep one copy and a power
cut must not lose readings, set `confirm_hold_secs = 10`.

## Setup

| | |
|---|---|
| Two servers | Virtual machines with 16 GB RAM on a private network, KairoX and Cassandra 5.0.9 on each, one copy of the data, Cassandra's default save settings. The log was on a disk the system reports as a hard disk |
| Crash | `docker kill` of Cassandra on the first server, about 6 seconds into a stream from 8 senders, one reading per request. Then start it again and count |
| Power cut | A cloud virtual machine with 4 vCPU and 16 GB RAM. All data sat on an ext4 file system that was shut down without writing what was still in memory, then mounted again |
| Counted as lost | KairoX had answered "saved", and a query over the raw readings did not return it afterwards |

**Limits.** The numbers are small: 3 crashes with 1.1.0 and 12 with the fix. The
power cut was simulated, not a pulled plug, so a disk that loses its own cache
is not covered. Losing a disk needs a second copy. Readings that arrive through
Kafka do not use this log and were not tested.

## Repeat it yourself

You need a Linux machine with Docker and Python 3.8 or newer. **Do not use a
production server:** the scripts kill Cassandra.

```sh
git clone https://github.com/KairoX-DB/KairoX && cd KairoX

# 1. Cassandra alone: address, container, copies, kill, rounds
python3 tests/bench/cassandra_direct.py 127.0.0.1 kairox-cassandra-1 1 kill 3

# 2. Through KairoX: address, Cassandra container, crashes, a name for the run
python3 tests/bench/cassandra_crash.py 127.0.0.1:8080 kairox-cassandra-1 6 mytest

# 3. Power cut, as root, with its own throwaway Cassandra:
#    KairoX program, a free port, confirm_hold_secs, cuts
sudo python3 tests/bench/power_cut.py ./kairox 18900 1 4
```

`docker ps` shows the name of your Cassandra container. Set
`confirm_hold_secs = 0` in the `[wal]` section to see the old behaviour. The
second script leaves metrics named `losstest.*` behind; the other two clean up.
