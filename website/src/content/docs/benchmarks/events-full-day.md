---
title: "Test report: a full day of events"
description: "11.2 million events in 24 hours with searches running: none missing, none double. Plus crashes, a lost disk and a move to another server. With the scripts to repeat it."
template: splash
---

**Result: 11,232,000 events sent in 24 hours, 130 every second, while searches
ran. All were there at the end, each exactly once.** No save and no search
failed.

| | |
|---|--:|
| Events sent | 11,232,000 |
| Missing or double at the end | **0** |
| Requests that saved events, 13 events each | 864,000 |
| Searches during the test | 67,726 |
| Failed saves or searches | **0** |
| Searches for the newest events that missed a saved one | **0** |
| Space in Cassandra, one copy | 1.2 GB |
| Memory of the Events add-on | 21 to 31 MB |

*Run on 31 December 2026 and 1 January 2027 with the code of KairoX Events
0.1.0. All output is in
[`tests/bench/results/2027-01-01-events-full-day.txt`](https://github.com/KairoX-DB/KairoX/blob/main/tests/bench/results/2027-01-01-events-full-day.txt),
and the test itself is [on GitHub](https://github.com/KairoX-DB/Kairox-Events/actions/runs/52886601861).*

## How long requests took

GitHub ends a job after 6 hours, so the day ran in 5 parts of 4.8 hours. Each
part went on with the data of the one before. Typical time, and in brackets the
time that 99 of 100 requests stayed under, in milliseconds:

| Request | Part 1 | Part 2 | Part 3 | Part 4 | Part 5 |
|---|--:|--:|--:|--:|--:|
| Save 13 events | 2.1 (103) | 2.8 (6) | 2.0 (4) | 1.9 (7) | 2.3 (6) |
| The newest 100 events | 10 (19) | 13 (22) | 9 (16) | 9 (17) | 12 (21) |
| A word in the messages of 10 minutes | 78 (111) | 91 (126) | 64 (89) | 56 (82) | 95 (132) |
| One source over 24 hours, counted per hour | 15 (31) | 48 (66) | 55 (67) | 70 (98) | 152 (172) |
| All events of one hour, counted per category | 992 (1,072) | 1,138 (1,250) | 798 (850) | 714 (831) | 1,243 (1,365) |

- The slowest save took 1.1 seconds, the slowest search 1.8 seconds.
- Part 1 had more slow saves than the others. We don't know why.
- Each part got a new machine from GitHub, so small differences between parts
  say little. The 24-hour search is different: it has more events to read in
  each part.

## When something fails

Four shorter tests, run on 1 January 2027:

| What we did | Events answered as saved | Missing or double |
|---|--:|--:|
| Killed Cassandra, then the add-on, three runs | 3 × 5,850 | **0** |
| Killed Cassandra 5 times under many small requests | 14,220 | **0** |
| Cassandra stopped answering, then one of two KairoX servers lost its disk, two runs | 2 × 6,500 | **0** |
| Cassandra **crashed**, then the same server lost its disk, two runs | 2 × 6,500 | 0 and **13** |

While Cassandra was away, searches found every waiting event.

### The 13 lost events

Cassandra says "saved" a moment before the data is safe on its disk. If it
crashes then, the add-on sends the events again from its own log. In the last
row that log was gone too, because we had deleted the server's disk. The 13
events had been confirmed by Cassandra in the 2 seconds before its crash.

**This can happen when two things fail together and Cassandra keeps only one
copy.** Keep [3 copies on 3 servers](../../install/cassandra/) if you can't
accept it.

An early version of the add-on also lost 13 events when only Cassandra crashed.
This test found that before the first release, and it is fixed.

### Moving events to another KairoX

We exported 9,000 events and 2 alarm steps to a file and imported it into an
empty KairoX. Everything was the same afterwards, also the list of open alarms.
A dry run saved nothing, and a second import added nothing.

## Setup

| | Full day | Shorter tests |
|---|---|---|
| Machine | GitHub runner, 4 vCPU, 15 GB RAM | Cloud machine, 4 vCPU, 16 GB RAM |
| Cassandra | 5.0.9, 2 GB heap, one server, one copy | 5.0.9, one server, one copy |
| Sent to | The add-on directly, not through KairoX | The add-on directly for the two tests that only kill, KairoX for the others |
| Searches | One per second, the four kinds in turn | After the failures |

**Limits**

- It was 24 hours of load, but not without a break: between two parts,
  everything was stopped for some minutes.
- Everything ran on one machine at a time. The two KairoX servers shared one
  Cassandra.
- Programs were killed and a disk was deleted, but no machine lost its power.

## Repeat it yourself

**The full day, without a server of your own:** fork
[Kairox-Events](https://github.com/KairoX-DB/Kairox-Events) on GitHub, open
**Actions**, choose **Full-day test** and then **Run workflow**. It takes about
25 hours. Each part prints its result and ends with `PASSED` or `FAILED`.

**On a Linux machine** with Docker, Rust, Node.js and Python 3:

```sh
git clone https://github.com/KairoX-DB/KairoX
git clone https://github.com/KairoX-DB/Kairox-Events
(cd KairoX/frontend && npm ci && npm run build)
(cd KairoX && cargo build -p kairox-server)
cd Kairox-Events && cargo build && cargo build --release

docker run -d --name events-test -p 127.0.0.1:9042:9042 cassandra:5.0
# wait about a minute until Cassandra has started

# One hour of load instead of 24, then reads everything back
python3 scripts/day-test.py target/release/kairox-events events-test /tmp/day 1 last

python3 scripts/kill-test.py target/debug/kairox-events events-test
python3 scripts/confirmed-loss-test.py target/debug/kairox-events events-test
python3 scripts/lost-disk-test.py ../KairoX/target/debug/kairox target/debug/kairox-events events-test
python3 scripts/lost-disk-test.py ../KairoX/target/debug/kairox target/debug/kairox-events events-test kill
python3 scripts/export-import-test.py ../KairoX/target/debug/kairox target/debug/kairox-events events-test
```

**Use a Cassandra that holds nothing you need.** The scripts kill it.
