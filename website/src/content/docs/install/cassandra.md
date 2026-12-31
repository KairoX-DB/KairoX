---
title: Set up Cassandra for KairoX
description: "Prepare Apache Cassandra 5.0.7+ as time-series storage for KairoX: keyspace, schema, replication, authentication and TLS."
---

KairoX stores data in **Apache Cassandra 5.0.7 or later** (5.0.7 fixes
CVE-2026-27314). It talks to Cassandra through the `scylla` Rust driver.

## Datacenters

KairoX is designed for one Cassandra cluster with two datacenters:

- **`dc_write`** takes ingest at `LOCAL_QUORUM`.
- **`dc_read`** serves queries, so dashboards never compete with ingest for
  disk and CPU.

A small install can use one datacenter for both; `read_datacenter` defaults
to `write_datacenter`. Use `GossipingPropertyFileSnitch` and set the
datacenter name in `cassandra-rackdc.properties`:

```properties
dc=dc_write
rack=rack1
```

## Keyspaces

With `create_schema = true` (the default) KairoX creates:

| Keyspace | Contents |
|---|---|
| `kairox` (configurable) | Series, tag index, point rows, string index |
| `kairos_security` (configurable) | Admin password hash and API key records, as JSON in table `kv` |

Replication for new keyspaces comes from `replication`:

```toml
[storage.cassandra]
contact_points = ["cass-1:9042", "cass-2:9042", "cass-3:9042"]
write_datacenter = "dc_write"
read_datacenter = "dc_read"
replication = { dc_write = 3, dc_read = 3 }
```

To manage schema yourself, set `create_schema = false` and create the
keyspaces with `NetworkTopologyStrategy` before starting KairoX. Replicate
`kairos_security` to every datacenter.

## Schema in brief

Points are stored one per row in rows covering three weeks of a series,
with a tag index built on roaring bitmaps for fast series lookup. Finished
hours can be packed into compressed blocks (Gorilla encoding) by the
Compress history job, about ten times smaller on disk. See
[Storage](../../architecture/storage/). With `create_schema = false`, also
create the `point_blocks` table before upgrading, and this one, which tells
every KairoX server about deleted metrics:

```sql
CREATE TABLE kairox.deleted_metrics
  (id int PRIMARY KEY, version bigint, names frozen<list<text>>);
```

KairoX does not run on an existing KairosDB keyspace; an
[import job](../../api/jobs/#import-from-kairosdb) copies the data over.

## Authentication and TLS

```toml
[storage.cassandra]
username = "kairox"
password = "..."

[storage.cassandra.tls]
ca_file = "/etc/kairox/tls/cassandra-ca.pem"
cert_file = "/etc/kairox/tls/client.pem"   # optional, mutual TLS
key_file = "/etc/kairox/tls/client.key"
```

See [TLS](../../security/tls/#cassandra).

## When Cassandra is down

KairoX starts even when Cassandra is unreachable (it connects lazily). Writes
go to the [write-ahead log](../../architecture/wal/) and are replayed when
Cassandra returns; queries fail until it does.

## Local test node

```sh
docker compose -f deploy/docker-compose.yml up cassandra
```

This starts one Cassandra 5.0.7 node in datacenter `dc_write` on port 9042.
