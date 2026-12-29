---
title: Scale KairoX to many nodes
description: Grow KairoX and Cassandra from one server to many, for high availability (HA) or for more space and throughput (Extend), with sample configurations.
---

A KairoX installation has two layers that grow separately:

| Layer | Holds | Add more when |
|---|---|---|
| **KairoX servers** | The REST API, connectors, the write-ahead log (points not yet in Cassandra), query processing | Ingest or query rate is too high for the servers you have, or you want a server to take over when one stops |
| **Cassandra nodes** | Every stored point, the series index and the settings | You need copies on more machines (HA), or more disk, disk bandwidth or CPU for storage (Extend) |

The two can share machines (small sites) or run apart (large sites).
**Cluster → Storage** in the web UI shows the Cassandra layout and tells you
what to change; **Cluster → Servers** shows every KairoX server and its disk.

Watch a second server join from the web UI in 3 steps (2 minutes;
[written steps](../cluster-setup/)):

<div class="kx-video">
  <iframe src="https://www.youtube-nocookie.com/embed/8AYnjXaDV0s" title="Video: a KairoX cluster in 3 steps" loading="lazy" referrerpolicy="strict-origin-when-cross-origin" allow="encrypted-media; picture-in-picture; fullscreen" allowfullscreen></iframe>
</div>

## Two ways to grow

### HA: copies of the data (Cassandra nodes 1 to 3)

The first three Cassandra nodes are about surviving a failure, not about
space. With a **replication factor (RF) of 3**, every point is stored on
three nodes. Writes and reads use `LOCAL_QUORUM`: two of the three copies
must answer. So:

- one node can be down (crashed, rebooting, being patched) and reads and
  writes go on as normal;
- every node holds **all** the data, so usable space is the space of **one**
  node.

| Cassandra nodes | RF | Survives | Usable space |
|---|---|---|---|
| 1 | 1 | nothing: the node down means no storage | 1 disk |
| 2 | 2 | nothing for quorum (2 of 2 needed); avoid | 1 disk |
| 3 | 3 | one node down | 1 disk |

Two nodes are not HA: quorum of two is both. Go from one node straight to three.

### Extend: more space and throughput (node 4 onwards)

Once RF is 3, every node you add **adds space**. Cassandra spreads the data
so each node holds about RF / N of it:

| Cassandra nodes | RF | Survives | Usable space | Each node holds |
|---|---|---|---|---|
| 3 | 3 | 1 down | 1 disk | 100% |
| 4 | 3 | 1 down | 1.3 disks | 75% |
| 6 | 3 | 1 down per 3 copies | 2 disks | 50% |
| 9 | 3 | 1 down per 3 copies | 3 disks | 33% |
| N | 3 | 1 down per 3 copies | N / 3 disks | 3 / N |

The rule: **usable space = N × disk ÷ RF**. Throughput grows the same way,
because each write lands on 3 of the N nodes.

Cassandra keeps **full copies, not parity**. There is no point where it
switches to parity or erasure coding; adding nodes past RF simply spreads
the copies over more machines. RF stays 3 unless you want to survive two
failures at once (RF 5) or use a second datacenter.

### Adding KairoX servers

KairoX servers are added for rate, not for space:

- **2 or 3 servers** behind a load balancer for HA: a server that stops is
  noticed in about 4 seconds, and its series move to the others (tested:
  [test report](../../benchmarks/cluster-test-report/)).
- **More servers** when ingest or queries need more CPU. Each server takes
  an equal share of the 4,096 shards.

A KairoX server's own disk only holds the write-ahead log: points that are
not in Cassandra yet. Size it for how long Cassandra may be away
(`[wal] max_bytes`, default 10 GB).

## Add a node or add a drive?

| Situation | Do this |
|---|---|
| One Cassandra node is full, the others are not | Run `nodetool status`: if the load is uneven, the node has more data than its share. Check its token count, then add a drive to it or replace it with a bigger one |
| All Cassandra nodes are filling up | **Add a node** (Extend). Space grows by disk ÷ RF per node |
| Disks are fine but writes or queries are slow, CPU or disk I/O is high on storage | **Add a node**: each one takes a share of the work |
| A node has CPU to spare and you only need space | **Add a drive** to every node (see below), or add nodes |
| You need to survive a node failure | Get to **3 nodes with RF 3** first (HA) |
| Data is too big but you keep more detail than you need | **Compress existing data** (Assets → Compression) before buying hardware |

Cassandra needs free space to compact its files: keep each node's data disk
**below about 50% full** with the default compaction strategy (it may need
as much space again while it merges large files). KairoX warns at 80% on
**Cluster → Storage**.

### Adding a drive to a Cassandra node

Cassandra can spread data over several directories (`data_file_directories`
in `cassandra.yaml`), one per drive. A drive that fails takes the whole node
down (`disk_failure_policy: stop`); the other two copies keep the data
available while you replace it. Alternatively, grow the volume with LVM.
Either way, restart the node after changing `cassandra.yaml`, one node at a
time.

### Making room without new hardware

**Assets → Compression → Compress existing data** applies a deadband or
swinging-door rule to points already stored and deletes the ones the rule
would not have kept. *Count first* shows how many would go. It only ever
deletes points between two kept points, so stopping it early is safe.
Cassandra frees the space when it compacts the deleted points, after
`gc_grace_seconds` (10 days by default).

## Snitch, datacenters and racks

The **snitch** tells Cassandra where each node is, so it puts the three
copies on different racks. Use `GossipingPropertyFileSnitch`:

```yaml
# cassandra.yaml, every node
endpoint_snitch: GossipingPropertyFileSnitch
```

```properties
# cassandra-rackdc.properties, per node
dc=dc_write
rack=rack1
```

- A **datacenter** is a group of nodes that holds its own copies. KairoX
  writes to `write_datacenter` and reads from `read_datacenter`.
- A **rack** is a failure domain: a server rack, a hypervisor host, a power
  feed, a cloud zone. Use **as many racks as copies** (3 racks for RF 3) or
  one rack for everything. Two racks for three copies loads them unevenly.
- Set the datacenter and rack **before** a node first starts; changing them
  later means rebuilding the node.

`SimpleSnitch` (the Cassandra default) knows no racks and puts copies
anywhere. **Cluster → Storage** warns when it is in use with more than one
node.

### Changing the number of copies

KairoX creates its keyspaces with `replication` from the config. To change
it later (for example from 1 to 3 when you grow to three nodes):

```sql
ALTER KEYSPACE kairox WITH replication =
  {'class': 'NetworkTopologyStrategy', 'dc_write': 3};
ALTER KEYSPACE kairos_security WITH replication =
  {'class': 'NetworkTopologyStrategy', 'dc_write': 3};
```

Then run `nodetool repair -full kairox` and `nodetool repair -full
kairos_security` on each node, one at a time, so the new copies are filled.
Keep `replication` in the KairoX config in step, for new installs.

## Sample configurations

### Single server (development, small site)

```toml
# kairox.toml
[storage]
backend = "cassandra"
[storage.cassandra]
contact_points = ["127.0.0.1:9042"]
write_datacenter = "dc_write"
replication = { dc_write = 1 }
```

No HA: if the machine stops, ingest stops. Connectors and devices should
buffer and retry.

### HA: three machines, each with KairoX and Cassandra

```properties
# cassandra-rackdc.properties: rack1 / rack2 / rack3 on the three machines
dc=dc_write
rack=rack1
```

```yaml
# cassandra.yaml, all three
cluster_name: plant
endpoint_snitch: GossipingPropertyFileSnitch
seed_provider:
  - class_name: org.apache.cassandra.locator.SimpleSeedProvider
    parameters:
      - seeds: "10.0.0.11,10.0.0.12"
```

```toml
# kairox.toml, all three (node_id differs)
[node]
role = "all"

[storage]
backend = "cassandra"
[storage.cassandra]
contact_points = ["10.0.0.11:9042", "10.0.0.12:9042", "10.0.0.13:9042"]
write_datacenter = "dc_write"
replication = { dc_write = 3 }

[cluster]
enabled = true
node_id = "kx-1"
discovery = { method = "seeds", seeds = ["10.0.0.11:8091", "10.0.0.12:8091"] }
# secret: set KAIROX_CLUSTER_SECRET, the same on every server
```

Put a load balancer (or DNS with all three addresses) in front of port 8080.
Any one machine can stop.

### Extend: six Cassandra nodes, three KairoX servers

Cassandra nodes `cass-1` … `cass-6` on racks `rack1` … `rack3` (two per
rack), RF 3: usable space is two nodes' disks. KairoX runs on three separate
machines:

```toml
[storage.cassandra]
contact_points = ["cass-1:9042", "cass-2:9042", "cass-3:9042"]
write_datacenter = "dc_write"
replication = { dc_write = 3 }
```

Grow by adding Cassandra nodes in threes (one per rack) to keep racks even.

### Large: separate write and read datacenters

```properties
# ingest side                     # query side
dc=dc_write                       dc=dc_read
rack=rack1                        rack=rack1
```

```toml
[storage.cassandra]
contact_points = ["w-1:9042", "w-2:9042", "r-1:9042"]
write_datacenter = "dc_write"
read_datacenter = "dc_read"
read_consistency = "local_quorum"   # or local_one for faster dashboards
replication = { dc_write = 3, dc_read = 3 }
```

Ingest servers (`role = "ingest"`) write to `dc_write`; query servers
(`role = "query"`) read from `dc_read`; Cassandra copies between them. Heavy
dashboards never slow ingest down.

## Adding and removing nodes

**Add a Cassandra node.** Give it the cluster name, snitch, datacenter, rack
and seeds, start it, and wait until `nodetool status` shows it `UN` (up,
normal). Then run `nodetool cleanup` on the older nodes, one at a time, to
delete the data they no longer own. Only then is the space free.

Add **one node at a time**: start the next one only after the last shows
`UN`. Two nodes that join at the same moment can pick the same token
ranges, and one of them then owns nothing (`nodetool status` lists only one
of them). We hit this while building the test cluster; the fix is to stop
the node that is missing, delete its data folder and start it again alone.

**Remove a Cassandra node.** Run `nodetool decommission` on it. Its data
streams to the others first, so make sure they have room.

**Add a KairoX server.** Same config with its own `node_id`, the cluster
secret and the seeds. It joins within seconds and takes its share of the
shards; nothing else to run.

**Remove a KairoX server.** Stop it (`systemctl stop kairox`). It tells the
others it is leaving, they take over its shards at once, and it stores what
its write-ahead log still holds before it exits.
