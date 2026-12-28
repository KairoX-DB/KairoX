---
title: Industrial data historian features
description: What KairoX adds for plant and process data on top of KairosDB, how to turn each feature on, and how to use it.
---

KairoX stores time series like KairosDB, and adds what a plant historian
needs: data quality, source and server timestamps, booleans and states,
audited corrections, historian aggregates, an ISA-95 asset model and
deadband / swinging-door compression. All of it works with existing
KairosDB clients: a client that never uses a feature sees no difference.

| Feature | On by default? | Where |
|---|---|---|
| [Data quality](#data-quality) (good / uncertain / bad) | Yes | Write API, Query Explorer |
| [Source and server timestamps](#source-and-server-timestamps) | Yes; stamping by the server is opt-in | Write API, `[http] stamp_server_time` |
| [Booleans, text and states](#booleans-text-and-states) | Yes | Write API, Query Explorer |
| [Audited corrections](#audited-corrections) | Yes | `POST /api/v1/datapoints/corrections` |
| [Historian aggregates](#historian-aggregates) (`twa`, `interpolate`, `at_time`, `duration_in_state`) | Yes | Query API; `twa` also in the Query Explorer and roll-ups |
| [ISA-95 asset hierarchy](../assets/) | Yes (empty until you add assets) | **Assets** in the web UI |
| [Deadband and swinging-door compression](../compression/) | Switched on, but does nothing until you add a rule | **Assets → Compression** |
| [Clock drift check](#clock-drift) | Yes, warns at 5 minutes | `[http] max_clock_drift_secs` |

## Data quality

Every value carries a quality: `good`, `uncertain` or `bad`, the OPC UA
severities. Values are good unless the writer says otherwise.

**Use it.** Send the quality as a third element of a data point, or as a
`quality` field:

```json
[
  { "name": "boiler.temp", "tags": { "site": "plant1" },
    "datapoints": [[1700000000000, 81.2], [1700000001000, 0, "bad"]] },
  { "name": "boiler.flow", "tags": { "site": "plant1" },
    "timestamp": 1700000000000, "value": 3.4, "quality": "uncertain" }
]
```

A number is read as an OPC UA StatusCode (`0x80340000` is bad), so gateways
can pass the code through.

- **Aggregators skip bad values**, as OPC UA aggregates do: an average is
  never pulled down by a sensor fault.
- **Raw queries** return the quality with `"include_quality": true`; values
  come back as `[timestamp, value, quality]`.
- **Time-weighted aggregates stop at a bad value.** `twa`, `interpolate`,
  `at_time` and `duration_in_state` leave out the time from a bad value to the
  next good one. See [Gaps](../../reference/aggregators/historian/).
- In the **Query Explorer** the line of raw values breaks at a bad value, and
  the table marks bad and uncertain ones.

So a collector that loses its device can write one bad value, and everyone
sees missing data instead of a flat line. The OPC UA connector does this by
itself.

## Source and server timestamps

A point's timestamp is when the device measured it (the source time).
Optionally a second time is kept: when a server or gateway received it.

```json
{ "name": "opc.temp", "tags": { "node": "ns=2;s=T1" },
  "datapoints": [[1700000000000, 20.5, "good", 1700000000012]] }
```

**Turn on** stamping by KairoX itself, for clients that do not send one:

```toml
[http]
stamp_server_time = true
```

Read it back with `"include_server_time": true` on a raw query. The gap
between the two times shows network or buffering delays at a glance.

## Booleans, text and states

Values can be numbers, `true` / `false`, or text: a pump state
(`"RUNNING"`), a batch ID, an alarm message.

```json
[
  { "name": "valve.open", "tags": { "valve": "V12" }, "datapoints": [[1700000000000, true]] },
  { "name": "pump.state", "tags": { "pump": "P3" }, "datapoints": [[1700000000000, "RUNNING"]] },
  { "name": "batch.id", "type": "string", "tags": { "line": "2" }, "datapoints": [[1700000000000, "0042"]] }
]
```

A string that looks like a number is stored as a number (KairosDB clients
send numbers as strings). Give the metric `"type": "string"` to keep codes
like `"0042"` as text. Numeric aggregators count booleans as 0 / 1, so the
`avg` of a boolean is the share of time-points it was true. The Query
Explorer draws booleans as 0 / 1 and states as steps.

## Audited corrections

Fix a wrong value without losing what was there. Every correction records
who made it, when, why, and the value before and after.

```sh
curl -X POST localhost:8080/api/v1/datapoints/corrections \
  -H 'Authorization: Bearer <api key>' -H 'Content-Type: application/json' -d '{
  "name": "flow", "tags": { "line": "1" },
  "datapoints": [[1700000000000, 12.0, "good"]],
  "reason": "meter recalibrated" }'
```

Read the history with `POST /api/v1/datapoints/corrections/query`. The
first `before` of a timestamp is the original value. Details:
[Writing data → Corrections](../../api/write/).

## Historian aggregates

Plant signals are not sampled evenly: a value is sent when it changes. Plain
averages then over-weight busy periods. KairoX adds aggregates that respect
time:

| Aggregator | Answers | Example use |
|---|---|---|
| `twa` | Time-weighted average of each bucket | Average tank level per hour |
| `interpolate` | The value at each bucket start, between the points around it | Hourly readings for a report, aligned across tags |
| `at_time` | The last value at or before each bucket start (sample and hold); works for text | Shift-start state of every machine |
| `duration_in_state` | How long the value equalled `state` in each bucket | Minutes a pump was `RUNNING` per shift (availability, OEE) |

**Use it** in the query API. `twa` is also in the Query Explorer, as
**Time-weighted average**, and in the [roll-up](../rollups/) form:

```json
{
  "start_absolute": 1700000000000, "end_absolute": 1700086400000,
  "metrics": [{
    "name": "pump.state", "tags": { "pump": "P3" },
    "aggregators": [{ "name": "duration_in_state", "state": "RUNNING", "unit": "minutes",
                      "sampling": { "value": 8, "unit": "hours" } }]
  }]
}
```

`twa` and `interpolate` interpolate linearly; add
`"interpolation": "step"` for set points and on/off signals that hold until
the next change. Start the query a little before the first bucket when the
value just before it matters. Full reference:
[Historian aggregates](../../reference/aggregators/historian/).

## Clock drift

A device with a wrong clock writes points in the future. KairoX logs a
warning and counts them in `kairox_future_points_total` when they are more
than `max_clock_drift_secs` (default 300) ahead of the server clock:

```toml
[http]
max_clock_drift_secs = 300
```

## Next

- Model your plant: [ISA-95 asset hierarchy](../assets/)
- Store less without losing the shape of the signal:
  [Deadband and swinging-door compression](../compression/)
