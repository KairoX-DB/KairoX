# Connectors

Plant protocols (OPC UA, MQTT / Sparkplug B, Modbus, OTLP, ...) are not built
into KairoX. They run as **connectors**: separate processes with their own
release cycle that push data points to a node over gRPC
([ADR 0004](adr/0004-connectors-over-grpc.md)).

## Turning the endpoint on

The connector endpoint is off by default. In `kairox.toml`:

```toml
[connectors]
enabled = true
listen = "127.0.0.1:8090"        # this host only; "0.0.0.0:8090" for other machines
# tls = { cert_file = "/etc/kairox/tls/server.pem", key_file = "/etc/kairox/tls/server.key" }
max_batch_points = 50000
```

| Key | Type | Default | Meaning |
|---|---|---|---|
| `connectors.enabled` | bool | `false` | Serve the connector gRPC API |
| `connectors.listen` | string | `127.0.0.1:8090` | Address of the gRPC listener |
| `connectors.tls` | `{cert_file, key_file}` | none | gRPC over TLS (PEM files) |
| `connectors.max_batch_points` | integer | `50000` | Most points in one write batch; larger batches are rejected |

`KAIROX_CONNECTORS_LISTEN=0.0.0.0:8090` sets the address and turns the
endpoint on. Changes need a restart.

## Security

Connectors authenticate like any REST client: an API key (Security page) in
the `authorization: Bearer kx_...` metadata of every call. The key needs
**write** permission. In the `passwordless` and `mixed` access modes a call
without a key is accepted; in `authenticated` mode it is refused. A long
write stream re-checks its key every 30 seconds, so revoking a key stops a
running connector. Metric access rules and key metric scopes apply as for
`POST /api/v1/datapoints`: a batch naming a metric the key may not write,
or one of KairoX's own `_kairox.` metrics, is rejected (not retried).

A point carries a long, double, boolean (`bool_value`) or text/state
(`string_value`, up to 65,536 bytes) value, and optionally the time the
connector received it (`server_time_ms`), which is stored as the server
timestamp.

Use TLS whenever connectors are on other machines: without it the API key
travels in clear text (the node logs a warning).

## The protocol

`proto/kairox/connector/v1/connector.proto`, package `kairox.connector.v1`,
service `Connector`:

| RPC | What |
|---|---|
| `Handshake` | Connector name, version, instance, settings JSON schema, capabilities. The node answers with its version, `max_batch_points`, `max_in_flight` and a session id. |
| `ReportHealth` | The connector's health (shown on the Connectors page); the reply says whether the node can store data now. |
| `Write` (bidirectional stream) | Numbered `WriteRequest`s of series (metric, tags, points with value, quality and source time). One `WriteAck` per request, in order: `OK`, `RETRY` (storage unavailable, WAL full: send again later) or `REJECTED` (invalid: do not resend). |
| `WriteEvents` | Up to 10,000 events for the [KairoX Events](https://github.com/KairoX-DB/Kairox-Events) add-on, all or none. `OK`: saved. `RETRY`: not saved, keep them and send them again. `REJECTED`: `message` says what is wrong. Nodes with this RPC list `events` in their capabilities. The key needs write access to `event:<stream>`. Alarms go to `POST /api/v1/alarms`. |

Validation is the same as for `POST /api/v1/datapoints`: a metric name, 1 to
256 non-empty tags, finite values. An error rejects the whole batch.

Backpressure: the node stores one batch at a time and acks it before reading
the next; a connector keeps at most `max_in_flight` (8) batches unacknowledged.
Writes are idempotent (same series and timestamp overwrite), so resending
after a broken stream is safe.

The contract is versioned: within `v1` fields and RPCs are only added. Other
languages generate a client from the `.proto` file.

## Writing a connector in Rust

`kairox-connector-sdk` does the handshake, batching, acks, retries and
reconnects:

```rust
use kairox_connector_sdk::{Client, ClientConfig, Quality, Sample, Value};

let cfg = ClientConfig::new("http://127.0.0.1:8090", "my-connector")
    .connector_version("0.1.0")
    .api_key(std::env::var("KAIROX_API_KEY").ok());
let client = Client::connect(cfg).await?;
client
    .send(Sample::new("boiler.temperature", now_ms, Value::Double(81.5))
        .tag("site", "north")
        .quality(Quality::Good))
    .await?;
client.close().await?; // flushes first
```

- `send` waits when `buffer_points` (200,000) points are unacknowledged, so
  a connector slows down instead of running out of memory while the node is
  down.
- `flush` waits until the node has acknowledged everything sent before it.
- Batches are sent when `max_batch_points` (5,000) is reached or every
  `flush_interval` (1 s).
- On `RETRY` or a broken connection the SDK waits (500 ms doubling to 30 s)
  and sends again; it handshakes again after a reconnect.
- `report_health` and `stats` feed the connector's own monitoring.
- `write_events` saves events and tries again until the node has them. It
  returns `Error::Rejected` when they are wrong. The SDK does not keep events
  on disk, so a connector that must not lose any keeps them until it returns.

An example connector that writes simulated sensors:

```text
KAIROX_CONNECTOR_URL=http://127.0.0.1:8090 cargo run -p kairox-connector-sdk --example random_walk
```

## Monitoring

`/metrics` has `kairox_connector_points_total`,
`kairox_connector_batches_total`, `kairox_connector_batches_rejected_total`,
`kairox_connector_batches_retry_total` and `kairox_connector_sessions`.
Points from connectors also count in `kairox_points_received_total`.

## Not yet

- Store-and-forward on the connector's disk (`kairox-wal`); today unsent
  points are held in memory only.
- The Connectors page (list, health, settings form from the schema). The
  node already keeps the list (`Api::connectors()`).
- Mutual TLS.
