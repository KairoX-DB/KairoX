---
title: "Test report: deleted metrics in a cluster"
description: "A metric deleted on one server and written again is found on both servers at once, also when one server was frozen during the delete. With the script to repeat it."
template: splash
---

**Result: every metric was found again at once, on both servers.** We deleted
metrics on one of two servers and used them again right away. Before the fix,
most of them stayed invisible for up to 5 minutes.

The table shows how many of 20 metrics were right on both servers. Two runs of
each version gave the same numbers.

| What we did | Before the fix | With the fix |
|---|--:|--:|
| Delete on server 1, write on server 1 | 8 | **20** |
| Delete on server 1, write on server 2 | 8 | **20** |
| Delete on server 2, write on server 1 | 0 | **20** |
| Delete on server 1 while server 2 is frozen, then write on server 2 | 8 | **20** |

*Run on 31 December 2026 with builds before their release. The full output is in
[`tests/bench/results/2026-12-31-deleted-metric.txt`](https://github.com/KairoX-DB/KairoX/blob/main/tests/bench/results/2026-12-31-deleted-metric.txt).*

## What was wrong

Each server remembers which series it has already put in the index, so that it
does not write the same entries again. A delete removes the entries, but only
the server that handled the delete forgot them. The other one kept storing
readings without an index entry, so queries did not find them.

Now each delete is recorded in Cassandra, and every server checks that record
after each write to Cassandra. The servers send no message to each other, so a
server that was down or cut off cannot miss one.

## How it was tested

1. Write 20 metrics through both servers.
2. Delete them through one server.
3. Write one new reading to each at once, with the same tags.
4. After 3 seconds, read all of them on both servers. Right means that the new
   reading is there and the old ones are not.

| | |
|---|---|
| Machine | One cloud virtual machine with 4 vCPU and 16 GB RAM, everything on it |
| KairoX | Two servers in one cluster |
| Cassandra | One Cassandra 5.0 server, one copy of the data |
| Frozen | The process of server 2 is stopped before the delete and goes on after it |

## Repeat it

You need two KairoX servers in one cluster, Python 3.9 or newer, and a test
installation: the script writes the metrics `deltest.*` and deletes them at the
end. It takes about 1 minute.

```sh
curl -LO https://raw.githubusercontent.com/KairoX-DB/KairoX/main/tests/bench/deleted_metric.py
python3 deleted_metric.py --one http://10.0.0.1:8080 --two http://10.0.0.2:8080 \
  --password 'your admin password' \
  --pause "ssh 10.0.0.2 docker pause kairox-kairox-1" \
  --resume "ssh 10.0.0.2 docker unpause kairox-kairox-1"
```

Leave out `--pause` and `--resume` to skip the last case.

## Limits of this test

- Two servers on one machine with one Cassandra, not real servers.
- Each metric had one series.
- While servers of a cluster still run an older version, the fault can still
  happen: every server needs the new one.
