---
title: Data types and type locks
description: "Numbers, strings, true/false and arrays in KairoX: how to send each, what happens when one metric gets several types, and how to lock a metric to one type."
---

A temperature is a number. A pump's state is a word. A door is open or not. A
vibration sensor sends a thousand numbers at once. KairoX stores all four:

| Type | You send | For example |
|---|---|---|
| **Number** | `[1000, 21.5]` | temperature, energy counter |
| **String** | `[1000, "RUNNING"]` | machine state, batch ID, alarm text |
| **Bool** | `[1000, true]` | door open, pump on |
| **Array** | `[1000, [0.1, 0.4, 0.2]]` | vibration waveform, spectrum |

You declare nothing. KairoX sees the type of each value and remembers it with
the value.

## One metric, several types

Sensors do not always send what you expect. This one reports its own fault as a
word:

| Time | Value sent |
|---|---|
| 10:00 | 10 |
| 10:01 | `"ERROR"` |
| 10:02 | 11 |

KairoX keeps all three. What you get back depends on what you ask:

| You ask for | You get |
|---|---|
| the average | **10.5**, from the two numbers |
| the sum | **21** |
| every value | two results: the numbers `10, 11` and the string `"ERROR"` |
| how many values | two results: **2** numbers and **1** string |

So a word never spoils an average, and you can still find it.

### The rules

- **Calculations** such as `avg`, `sum`, `min` and `max` use only the numbers. In
  a metric without numbers, true and false count as 1 and 0.
- **All values, `count`, `first`, `last`, `gaps` and `trim`** give one result per
  type, in this order: number, bool, string, array.
- **`at_time` and `duration_in_state`** look at all values except arrays
  together, because a state lasts until the next value of any type.
- **Roll-ups and `save_as`** save the first of these results, so the numbers when
  there are any.
- Whole numbers and decimals are both numbers. `10` and `10.5` belong together.

A metric with one type gives one result.

:::note[Numbers in quotes]
`"11"` is stored as the number 11, because many senders put numbers in quotes.
To keep it as text, for example an ID such as `"0042"`, send
`"type": "string"` with the metric or
[lock the metric to string](#lock-a-metric-to-one-type).
:::

## Arrays

Send a list of numbers as the value:

```sh
curl -X POST localhost:8080/api/v1/datapoints -H 'Content-Type: application/json' -d '[
  { "name": "pump.vibration", "tags": { "pump": "P3" },
    "datapoints": [[1767175200000, [0.12, 0.48, -0.31, 0.05]]] }
]'
```

A query returns the same list:

```json
"values": [[1767175200000, [0.12, 0.48, -0.31, 0.05]]]
```

An array is one value with one timestamp. KairoX stores and returns it, but does
not calculate with it: every aggregator leaves arrays out. In the Query Explorer
you see arrays in the table, not in the chart.

| Accepted | Refused |
|---|---|
| `[1, 2, 3]` | `[]` (empty) |
| `[1, 2.5]` (all become decimals) | `[[1, 2], [3, 4]]` (a list of lists) |
| up to 65,536 numbers | `[1, "2"]`, `[1, null]`, `[true]` |

:::caution[Large arrays need disk space]
An array of 1,000 decimals takes up to 8 KB. One per second is about 700 MB a day
before Cassandra compresses it. Send waveforms once a minute or when something
happens, not all the time.
:::

## Lock a metric to one type

By default a metric takes every type. For some metrics you would rather hear about
a wrong value at once, such as an energy meter that you bill from. **Lock** such a
metric, and KairoX refuses other types.

In the web UI, open **Assets > Type locks**, type the metric's name, pick the type
and choose **Lock metric**. Or use the API as an administrator:

```sh
curl -u admin -X POST localhost:8080/api/v1/type-locks \
  -H 'Content-Type: application/json' \
  -d '{ "metric": "energy.main", "type": "number" }'
```

`type` is `number` (the default), `string`, `bool` or `array`.

Now a sender pushes `10`, `"ERROR"` and `10.5`. The answer is `400`:

```json
{ "errors": [
  "metric 'energy.main' is locked to number: the string \"ERROR\" at 1767175260000 was refused",
  "the other 2 values of this request were saved"
] }
```

The good values are saved, so there is no need to send them again.

### Good to know

- **Only new metrics.** A metric that already holds data cannot be locked (`409`).
  Lock it before the first value arrives.
- **All servers at once.** In a cluster every running server confirms the lock
  before it is set. If one does not, you get `503` and nothing changes.
- **A refused value is gone** unless the sender keeps it. The
  [OPC UA connector](../../connectors/opc-ua/) does not send it again. Do not lock
  a metric whose sender sometimes reports a fault as text and you need that text.
- **If Cassandra is away,** the locks a server knows stay in force, also after a
  restart. A metric this server has not seen since it started is then accepted
  without a check.
- **Removing a lock** changes no data. Deleting the metric removes its lock too.
- **Results of roll-ups and `save_as`,** and readings that another program writes
  into KairoX's Kafka topic, are not checked.

| Call | What it does |
|---|---|
| `GET /api/v1/type-locks` | List the locks |
| `POST /api/v1/type-locks` | Lock a new metric (administrator) |
| `DELETE /api/v1/type-locks/{metric}` | Remove a lock (administrator) |

## Before you update a cluster

Update **every** server before you send arrays or set a lock. A server with an
older version cannot read arrays and leaves them out of its answers. A lock cannot
be set until all servers have the new version.

How we checked all this: [test report](../../benchmarks/data-types/).
