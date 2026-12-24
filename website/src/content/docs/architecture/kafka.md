---
title: Kafka tier
description: The optional Kafka or Redpanda tier between ingest and storage, and how it keeps writes safe.
---

KairoX can put a Kafka or Redpanda topic between the servers that accept
writes and the servers that store them. It is **off by default** and most
installations do not need it: the [write-ahead log](../wal/) already rides
out Cassandra outages. Turn it on when:

- an accepted write must survive the loss of an ingest server's disk, or
- the write rate is more than one Cassandra cluster absorbs in real time,
  and you want a buffer measured in hours or days, or
- other systems should read or replay the same stream of writes.

The design is recorded in
[ADR 0015](https://github.com/KairoX-DB/KairoX/blob/main/docs/adr/0015-kafka-tier.md).

## How it works

```
clients ──> ingest (mode = produce) ──> topic ──> consumers (mode = consume) ──> Cassandra
                 204 after the brokers ack         offset saved after Cassandra ack
```

- **Produce.** A write accepted by the REST API or a connector is appended
  to the topic. The client gets its `204` only after the brokers
  acknowledged every record (all in-sync replicas). If they do not answer
  within `request_timeout_ms` the client gets `503` and retries.
- **Consume.** A consumer reads its partitions and writes the batches into
  Cassandra (or the memory backend) directly; the topic is its buffer, so
  the local WAL is not used for them. The read position (offset) of a
  partition is saved only after Cassandra accepted the points. If Cassandra
  is down the consumer retries and the offset stays where it is.
- **At least once.** After a crash a consumer may store the last batch
  again. That is harmless: a write of the same series and timestamp
  overwrites itself with the same value.
- **Nothing lost in translation.** Records use the WAL's binary format, so
  numbers, text and boolean values, quality codes and server timestamps
  arrive unchanged. Each series always goes to the same partition, so its
  writes stay in order. Large writes are split under `max_record_bytes`.

## Configure

```toml
[kafka]
enabled = true
brokers = ["redpanda-0:9092", "redpanda-1:9092", "redpanda-2:9092"]
topic = "kairox-points"
mode = "both"              # produce | consume | both
consumer_count = 3         # servers consuming the topic
consumer_index = 0         # this one (or KAIROX_KAFKA_CONSUMER_INDEX)
partitions = 12            # when KairoX creates the topic
replication_factor = 3
```

Every key is listed under [Configuration](../../reference/configuration/#kafka)
and on the Settings page. A common layout: every ingest server uses
`both`, with `consumer_count` equal to the number of ingest servers and
each its own `consumer_index`. The [Helm chart](../../install/kubernetes/)
sets this up from the StatefulSet pod names.

### TLS and SASL

Brokers that need encryption or a sign-in (managed Kafka, a secured
Redpanda) take two more sections:

```toml
[kafka.tls]
enabled = true
ca_file = "/etc/kairox/tls/kafka-ca.pem"   # leave out for a public CA

[kafka.sasl]
mechanism = "scram-sha-512"                 # none | plain | scram-sha-256 | scram-sha-512
username = "kairox"
# password from KAIROX_KAFKA_SASL_PASSWORD
```

A client certificate (`cert_file`, `key_file` under `[kafka.tls]`) is
supported for brokers that require one. On the Settings page, **Test
connection** checks the brokers, TLS and sign-in with the values on the page
before you save them.

## Partitions and consumers

Consumer `i` of `n` reads the partitions `p` with `p % n == i`. The
assignment is fixed: while a consumer is down its partitions wait (nothing
is lost, the lag grows) until it is back. Use at least as many partitions as
you plan consumers. Offsets are kept in the database under the metadata
service `kairox.kafka.offsets`, next to the data they describe.

## Monitoring

`GET /metrics` adds:

| Metric | Meaning |
|---|---|
| `kairox_kafka_connected` | 1 while connected to a broker |
| `kairox_kafka_produced_points_total`, `..._records_total` | Points and records appended |
| `kairox_kafka_produce_errors_total` | Writes refused because the brokers did not acknowledge (503) |
| `kairox_kafka_consumed_points_total`, `..._records_total` | Points and records stored |
| `kairox_kafka_consumer_lag_records` | Records in this node's partitions not yet stored |
| `kairox_kafka_store_errors_total`, `kairox_kafka_commit_errors_total` | Retried store writes and offset saves |
| `kairox_kafka_offset_resets_total` | Saved offsets already removed by retention: data was lost, raise retention |
| `kairox_kafka_decode_errors_total` | Records that were not KairoX batches (saved under `<data_dir>/kafka-dead-letter/`) |

`GET /api/v1/health/status` adds a line with the mode, topic, connection and
lag.

## Limits

- No TLS or SASL to the brokers yet: keep them on a private network.
- No automatic rebalancing of partitions between consumers.
- A delete does not wait for writes still in the topic; a point written just
  before a delete may come back when it is consumed afterwards.
