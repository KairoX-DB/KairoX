---
title: Write data with the REST API
description: "Push time-series data points to KairoX with POST /api/v1/datapoints: JSON format, tags, timestamps, quality, gzip and errors."
---

```http
POST /api/v1/datapoints
Content-Type: application/json
```

The body is an array of metric objects, or a single metric object.

## Many points per series

```json
[
  {
    "name": "boiler.temp",
    "tags": { "site": "north", "unit": "b1" },
    "datapoints": [
      [1700000000000, 482.6],
      [1700000060000, 483.1]
    ]
  }
]
```

## One point

```json
{
  "name": "boiler.pressure",
  "timestamp": 1700000000000,
  "value": 12.4,
  "tags": { "site": "north", "unit": "b1" }
}
```

## Rules

| Field | Rule |
|---|---|
| `name` | Required, not empty, at most 4,096 bytes |
| `tags` | Required, at least 1 and at most 256 tags; names and values are non-empty strings of at most 4,096 bytes |
| timestamps | Milliseconds since the Unix epoch (a JSON integer) |
| values | Integers are stored as longs, other numbers as doubles. NaN and infinities are rejected. `true` and `false` are booleans; other strings are text; a list of 1 to 65,536 numbers is an [array](../../guides/data-types/#arrays) |

## Series identity and duplicates

A **series** is the metric name plus its **full set of tags**. Two writes
belong to the same series only when the name and every tag name and value
are equal; the order of the tags in the JSON does not matter. A point is
stored under its series and timestamp, so:

| You write | What KairoX stores |
|---|---|
| The same series and timestamp again, with a new value | One point: the later write **replaces** the value. No history is kept (use [corrections](#corrections-that-keep-originals) to keep the original) |
| The same metric and timestamp with a **different tag set** (3 tags, then only 1 of them) | **Two** points in two series. Neither replaces the other |
| The same series and timestamp twice in **one** request | One point; which of the two values is kept is not defined. Send each timestamp once per series |
| A metric with no tags | Refused with `400` (`tags count must be greater than or equal to 1`), as in KairosDB 1.x |

KairosDB 1.3 behaves the same way in all four cases; its documentation just
does not say so.

### Example

These two writes both go to `flow` at the same timestamp:

```json
[{ "name": "flow", "tags": { "site": "p1", "line": "a", "unit": "m3" }, "datapoints": [[1767312000000, 5]] }]
```

```json
[{ "name": "flow", "tags": { "site": "p1" }, "datapoints": [[1767312000000, 7]] }]
```

They are two series, `{site=p1, line=a, unit=m3}` and `{site=p1}`, so both
values are kept. A query without tag filters merges every series of the
metric into one result, so it returns **both** points at the same
timestamp, and aggregators work on both:

| Query | Result at 1767312000000 |
|---|---|
| `{"name": "flow"}` | `[1767312000000, 5], [1767312000000, 7]` (and the result's `tags` list every value seen: `site=p1`, `line=a`, `unit=m3`) |
| `{"name": "flow", "tags": {"line": ["a"]}}` | `[1767312000000, 5]` only |
| `{"name": "flow", "aggregators": [{"name": "sum", "sampling": {"value": 1, "unit": "seconds"}}]}` | `[1767312000000, 12.0]` |
| `{"name": "flow", "group_by": [{"name": "tag", "tags": ["line", "unit"]}]}` | Two results: 5 in group `{line: a, unit: m3}`, 7 in the group of series without those tags |

So when a device sometimes sends fewer tags, its points land in a second
series and are added into sums and averages. Keep the tag set of a source
fixed, or filter by a tag that every write carries.

The group of series that lack a `group_by` tag is reported as `"group": {}`
in KairoX; KairosDB reports the missing tags as empty strings
(`{"line": "", "unit": ""}`).

## Source and server timestamps

Plant data often carries two times: when the device measured the value
(the source timestamp) and when a server, such as an OPC UA server or a
gateway, received it (the server timestamp). The point's timestamp is
always the source timestamp: series are ordered, bucketed and queried by
it. The server timestamp is kept next to the value, as a fourth element
or a `server_timestamp` key; quality may be `null` there.

```json
{ "name": "opc.temp", "tags": { "node": "ns=2;s=T1" },
  "datapoints": [[1700000000000, 20.5, "good", 1700000000012], [1700000001000, 20.6, null, 1700000001009]] }
```

Set `stamp_server_time = true` in `[http]` to give every value written
without one the time KairoX received it (8 more bytes per stored value).
Read them back with `"include_server_time": true` on a raw query; the
difference between the two shows how late data arrives. Exports keep
server timestamps (a fourth element in JSON Lines, a `server_timestamp`
column in CSV and Parquet).

## Corrections that keep originals

To fix wrong values, such as readings from a meter that was out of
calibration, correct them instead of overwriting. The new values replace
the old ones for every query and aggregate; the old ones are kept with
who changed them, when and why. Needs write access.

```sh
curl -X POST http://localhost:8080/api/v1/datapoints/corrections -H 'content-type: application/json' -d '{
  "name": "flow", "tags": { "line": "1" }, "reason": "meter recalibrated",
  "datapoints": [[1700000000000, 12.0, "good"]]
}'
```

The body is one metric in the write format with the series' full tag set,
plus `reason`; the answer is `{"corrected": 1}`. A timestamp that had no
value gets one, with `null` as the value before.

Read the history with `POST /api/v1/datapoints/corrections/query`
(`metric`, optional `tags` filter, `start_absolute`, `end_absolute`). For
each corrected timestamp it lists every correction, oldest first; the
first `before` is the original:

```json
{ "metric": "flow", "results": [{ "tags": { "line": "1" }, "corrections": [{
  "timestamp": 1700000000000,
  "history": [{ "at": 1700000100000, "by": "api_key:3f2a", "reason": "meter recalibrated",
                "before": { "value": 12.5, "quality": "bad" },
                "after":  { "value": 12.0, "quality": "good" } }] }] }] }
```

The history is kept in the metric `_kairox.corrections`, hidden from
`/api/v1/metricnames` unless you ask with `prefix=_kairox.`. Names starting
with `_kairox.` cannot be written, and only the admin can delete them.
Deleting data does not delete its history.

## Strings, booleans and states

Besides numbers, a value can be a boolean or text: a string value or a
named state such as a pump's `"RUNNING"`, a batch ID or an alarm text.

```json
[
  { "name": "valve.open", "tags": { "valve": "V12" }, "datapoints": [[1700000000000, true]] },
  { "name": "pump.state", "tags": { "pump": "P3" }, "datapoints": [[1700000000000, "RUNNING"]] },
  { "name": "batch.id", "type": "string", "tags": { "line": "2" }, "datapoints": [[1700000000000, "0042"]] }
]
```

A string that reads as a number is stored as that number, because many
KairosDB clients send numbers as strings. To keep such values as text
(IDs with leading zeros, codes), give the metric `"type": "string"`.
`"type": "boolean"` also accepts `0`, `1`, `"true"` and `"false"`;
`"type": "long"` or `"double"` refuses text. Text is at most 65,536 bytes.

Queries return each value with its type. A metric that holds several types gives
one result per type, and calculations use only its numbers
([examples](../../guides/data-types/#one-metric-several-types)). In a metric
without numbers, numeric aggregators count
booleans as 0 and 1 (so `avg` of a boolean is the fraction of points that
were true). They skip text; `count`, `first`, `last`, `gaps`, `trim`,
`save_as`, `at_time` and `duration_in_state` take text as it is. See
[historian aggregates](../../reference/aggregators/historian/)
for time spent in a state. The Explorer plots booleans as 0 and 1 and
states as steps.

Exports keep the type: JSON Lines and Parquet (columns `value_bool` and
`value_text`, and `value_array` for arrays) bring it back on import. CSV holds
plain text, so on import `true`/`false` become booleans, numeric text becomes a
number and `[1,2.5]` becomes an array again.

## Data quality

KairoX stores a quality with every value: `good`, `uncertain` or `bad`
(the OPC UA severities). Values are good unless you say otherwise. Add the
quality as a third element of a data point, or as a `quality` field next
to `value`:

```json
[
  {"name": "boiler.temp", "tags": {"site": "plant1"},
   "datapoints": [[1700000000000, 81.2], [1700000001000, 0, "bad"]]},
  {"name": "boiler.flow", "tags": {"site": "plant1"},
   "timestamp": 1700000000000, "value": 3.4, "quality": "uncertain"}
]
```

A number is read as an OPC UA StatusCode: its top two bits give the
severity (`0x80340000` is bad). KairosDB clients that never send a quality
keep working unchanged.

## Compression

Send `Content-Encoding: gzip` with a gzipped body:

```sh
gzip -c points.json | curl -X POST localhost:8080/api/v1/datapoints \
  -H 'Content-Encoding: gzip' -H 'Content-Type: application/json' --data-binary @-
```

## Responses

- `204 No Content`: the batch is in the write-ahead log (after the group
  commit's fsync with the default `sync = "fsync"`). It becomes visible to
  queries once flushed to the backend, normally within milliseconds.
- `400 Bad Request`: the whole batch is rejected and nothing is written. The
  `errors` array names each problem, for example
  `metric[0](name=boiler.temp).datapoints[3].value must be a number.`
  One exception: when a [type lock](../../guides/data-types/#lock-a-metric-to-one-type)
  refuses values, the other values of the request are saved, and the answer says so.
- `503 Service Unavailable`: the WAL disk budget is full (Cassandra has been
  down for a long time). Retry with backoff; nothing was written.

## With an API key

```sh
curl -X POST https://historian.example.com:8080/api/v1/datapoints \
  -H "Authorization: Bearer $KAIROX_KEY" -d @points.json
```
