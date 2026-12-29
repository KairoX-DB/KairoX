---
title: "Test report: 79 million readings and Beast mode"
description: "A four-year chart over 79 million readings: 19.4 s with KairoX 1.0.4, 1.4 s with 1.1.0 and Beast mode. With the script and every step to repeat it."
template: splash
---

**Result: a chart over four years, 79,009,185 readings, went from 19.4 s with
KairoX 1.0.4 to 1.4 s with KairoX 1.1.0 and Beast mode on, about 14 times
faster.** Every daily average in every answer was correct. You can
[run the same test yourself](#repeat-it-yourself): one script, two public
releases, about 30 minutes.

| Version | Median of 5 | Fastest and slowest | Peak memory of KairoX |
|---|--:|--:|--:|
| KairoX 1.0.4 (before) | 19.43 s | 18.97 to 20.10 s | 4,568 MB |
| KairoX 1.1.0, Beast mode off (the default) | 1.57 s | 1.49 to 1.91 s | 222 MB |
| KairoX 1.1.0, Beast mode on | 1.38 s | 1.21 to 1.49 s | 371 MB |

**Most of the gain is not the switch.** Version 1.1.0 averages the readings
while it reads them, instead of loading all of them first. That is always on
and brings 19.4 s down to 1.6 s. [Beast mode](../../guides/beast-mode/) takes
off a little more, and helps most when
[several long queries arrive together](#several-long-queries-at-once).

*Run on 29 December 2026 with
[`tests/bench/beast_mode.py`](https://github.com/KairoX-DB/KairoX/blob/main/tests/bench/beast_mode.py).
The complete output is in
[`tests/bench/results/2026-12-29-beast-mode.txt`](https://github.com/KairoX-DB/KairoX/blob/main/tests/bench/results/2026-12-29-beast-mode.txt).*

## Setup

| | |
|---|---|
| Machine | One cloud virtual machine: 4 vCPU (Intel Xeon, 2.1 GHz), 16 GB RAM, virtual disk (1.5 GB/s when writing one large file). It ran KairoX, Cassandra and the test script together |
| System | Ubuntu 24.04, Docker 29.1 |
| KairoX | The public releases 1.0.4 and 1.1.0, installed with their `install.sh` and default settings |
| Cassandra | 5.0.9, one node, 4 GB heap (what the installer picks for 16 GB) |
| Data | Generated: 3 power meters, a reading about every 4.8 s from 2020-01-01 to 2024-01-01 |
| Query | The average per day of each meter over the four years, in one request to `/api/v1/datapoints/query`: 79,009,185 readings in, 4,383 averages out |
| Timing | From sending the request to having the whole answer, on the same machine. One run first, not counted, then 5 runs |

The query is what a Grafana panel sends for a long range. The times do not
include Grafana or drawing the chart.

**The data.** Each meter starts at 800 W. The power moves up or down by at most
20 W per reading and the time between readings varies between 4.69 and 4.89 s.
The numbers come from fixed seeds, so every machine gets the same readings.

**The check.** While it generates the readings, the script computes each daily
average itself. It compares all 4,383 averages of every answer with those, and
the number of readings KairoX says it read. A single different digit counts as
wrong. There were none.

## Several long queries at once

The same four-year query, sent 4, 8 and 16 times at the same moment to KairoX
1.1.0. Meanwhile four clients kept asking for a short one: one meter, one day,
which takes 3 ms on its own.

| | Beast mode off | Beast mode on |
|---|--:|--:|
| **4 at once:** first and last answer | 4.7 s, 4.7 s | 1.4 s, 5.5 s |
| Short queries meanwhile, median | 102 ms | 54 ms |
| **8 at once:** first and last answer | 8.9 s, 9.0 s | 1.6 s, 11.9 s |
| Short queries meanwhile, median | 8,701 ms | 73 ms |
| **16 at once:** first and last answer | 8.8 s, 17.9 s | 2.2 s, 23.4 s |
| Short queries meanwhile, slowest | 7.5 s, and 4 refused | 0.6 s, none refused |

With Beast mode on, long queries wait in line, so the first person gets a chart
early and short queries keep working. The price: the **last** long query is
done later than with Beast mode off. All long queries were answered, and all
answers were correct. KairoX used at most 426 MB.

## Repeat it yourself

You need a 64-bit Linux machine that has no KairoX on it, with 16 GB of memory
(1.0.4 used 4.6 GB for this query, next to Cassandra), 10 GB of free disk, internet access, `curl`,
`unzip` and Python 3.8 or newer. Do not use a production server: the test keeps
the CPU busy.

1. **Get the two releases and the script.** On an ARM server, write `arm64`
   instead of `amd64`.

   ```sh
   BASE=https://github.com/KairoX-DB/KairoX/releases/download
   curl -LO $BASE/v1.0.4/kairox-1.0.4-linux-amd64.zip
   curl -LO $BASE/v1.1.0/kairox-1.1.0-linux-amd64.zip
   unzip kairox-1.0.4-linux-amd64.zip
   unzip kairox-1.1.0-linux-amd64.zip
   curl -LO https://raw.githubusercontent.com/KairoX-DB/KairoX/main/tests/bench/beast_mode.py
   ```

2. **Install 1.0.4**, the version from before the change.

   ```sh
   (cd kairox-1.0.4-linux-amd64 && sudo ./install.sh --yes)
   ```

3. **Load the 79 million readings** through the normal write API. Here it took
   3 minutes.

   ```sh
   sudo python3 beast_mode.py load
   ```

4. **Compress them** with the [Compress history](../../api/jobs/#compress-stored-history)
   job. Here it took 5 minutes, 90 seconds of which are a wait.

   ```sh
   sudo python3 beast_mode.py pack
   ```

5. **Let Cassandra clean up.** The job has replaced the readings by compressed
   blocks, but the old rows stay on disk until Cassandra compacts its files.
   This does it now. Do not skip it; see [the limits](#limits-of-this-test).

   ```sh
   sudo docker exec kairox-cassandra-1 nodetool flush kairox
   sudo docker exec kairox-cassandra-1 nodetool compact kairox
   ```

6. **Time 1.0.4.**

   ```sh
   sudo python3 beast_mode.py time
   ```

7. **Upgrade to 1.1.0**, which keeps the data, and time it with Beast mode off
   and on.

   ```sh
   (cd kairox-1.1.0-linux-amd64 && sudo ./install.sh --yes)
   sudo python3 beast_mode.py time --beast off
   sudo python3 beast_mode.py time --beast on
   ```

8. **Several long queries at once.**

   ```sh
   sudo python3 beast_mode.py crowd --beast off
   sudo python3 beast_mode.py crowd --beast on
   ```

9. **Remove everything** when you are done, including the data.

   ```sh
   sudo kairoxctl uninstall --purge
   ```

For a quick look first, add `--days 100` to every `beast_mode.py` command: that
is 5.4 million readings and takes a few minutes. On a machine with less memory,
skip 1.0.4 and start with 1.1.0.

The script is one file of plain Python without extra packages, so you can read
what it does. If you get other results, please
[open an issue](https://github.com/KairoX-DB/KairoX/issues) with the output and
your hardware, also when they are worse.

## Limits of this test

- **Right after compressing, long queries are slow.** We first ran the test
  without step 5. KairoX 1.1.0 then took 25.8 s with Beast mode off and 27.2 s
  with it on, and 1.0.4 gave up with a storage timeout (`504`). Cassandra still
  had to skip the 79 million old rows. Cassandra also compacts by itself, but we
  did not measure how long that takes on a server that compresses a little every
  day.
- **Readings that are not compressed yet are slower.** Cassandra hands out single
  rows far more slowly than blocks, and Beast mode does not change that.
- **After a restart** of KairoX and Cassandra, with nothing cached, the first
  query took 2.4 s with Beast mode off and 2.6 s with it on (one run each).
- **Not every query gets faster.** Queries that
  [collect their points first](../../architecture/storage/#compressed-point-blocks),
  such as several series averaged together without `across_series`, still work
  as in 1.0.4.
- **Generated data, one machine, one Cassandra node.** Real meters compress
  differently, and other hardware gives other times. With only four cores, this
  test cannot say how much a larger server gains.
- **It compares KairoX with KairoX.** It says nothing about other databases. For
  KairosDB, see [KairoX vs KairosDB](../kairosdb/).

## Earlier numbers

Before the release, on 28 December 2026, we measured the same number of readings
on another cloud machine with 4 vCPU and 16 GB. You may have seen these numbers:

| Measured | Before | 1.1.0, Beast mode off | 1.1.0, Beast mode on |
|---|--:|--:|--:|
| API, 3 metrics, as in this report | 20.0 s | 2.1 to 2.4 s | 1.6 s |
| Query page, one metric grouped by meter | 23 s (one run) | not measured | 1.66 s (median of 5) |

That test wrote the compressed blocks straight into Cassandra with a tool of our
own, which others could not repeat. The test in this report replaces it: it uses
only the public API and public releases.
