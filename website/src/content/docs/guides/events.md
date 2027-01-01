---
title: Events
description: Save and search what happened in the plant, such as operator actions and system messages, and see it on your charts, with the optional KairoX Events add-on.
---

A reading says **how much**: the boiler is at 412 °C. An event says **what
happened**: at 08:30 Asha changed the setpoint of TIC101 from 400 to 412.5.

KairoX saves events with an optional add-on, **KairoX Events**. Connectors
push events to KairoX, and people and dashboards search them there. KairoX
never makes events itself: it checks no limits and raises no alarms. That
stays the job of the control system. It does keep the
[record of your alarms](../alarms/).

:::note[Needs KairoX 1.2.0]
Events need KairoX 1.2.0 or later and the add-on.
:::

![A chart of a boiler's drum level. Lines with labels mark events: the feed water pump stops, the level falls, an alarm is acknowledged, the level is normal again.](../../../assets/events/chart-on.jpg)

The pictures on this page show example data.

## Install the add-on

1. Open **Events**, then **Add-on**. You need to be an administrator.
2. Leave the version at `latest` and select **Install**.

![The Add-on page: version latest, disk space for new events, and the Install button.](../../../assets/events/install.jpg)

The add-on runs as a second container, `kairox-events`, beside KairoX. It uses
the database that KairoX already has, so there is nothing else to set up.
In a cluster, install it on every server that connectors or people connect to.
They all show the same events.

To update, open the same page and select **Update or apply**. If the new
version does not start, the one before it runs again. **Remove** stops the
add-on and keeps every saved event.

### A server without internet

Download the image file for your server from the
[releases of KairoX Events](https://github.com/KairoX-DB/Kairox-Events/releases),
copy it to the server and load it:

```sh
docker load -i kairox-events-<version>-linux-amd64-image.tar.gz
```

Then type that version on the **Add-on** page and select **Install**.

### Without the storage helper

KairoX installs the add-on through its storage helper, a small container that
the install script sets up. If you run KairoX another way, start the add-on
yourself and tell KairoX where it is:

| Environment variable of KairoX | |
|---|---|
| `KAIROX_EVENTS_URL` | Address of the add-on. Default `http://127.0.0.1:8094` |
| `KAIROX_EVENTS_TOKEN_FILE` | File with the token both share, at least 32 characters |

The [add-on's own page](https://github.com/KairoX-DB/Kairox-Events#settings)
lists its settings.

## Send events

Connectors use the same address as for readings, and an API key.

### The API key

Make one under **Security**, **API keys**. Limit it to `event:dcs1` with
write access, and it can send events to the stream `dcs1` and do nothing
else. For a program that also searches, choose read and write.

A request without a key is refused with 401 when sign-in is required. In the
[access mode](../../security/overview/) `passwordless`, which is the default,
KairoX accepts events and readings from anyone who can reach it. Choose
`authenticated` for a plant.

### The request

```sh
curl -X POST http://localhost:8080/api/v1/events \
  -H "Authorization: Bearer $KAIROX_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{
    "stream": "dcs1",
    "events": [{
      "time": "2026-12-29T08:30:00.125001Z",
      "id": "9f3a",
      "source": "Area1.Unit2.TIC101",
      "category": "action",
      "severity": 300,
      "message": "Setpoint changed",
      "value": 412.5,
      "user": "asha",
      "station": "OS1",
      "attributes": { "old": 400 }
    }]
  }'
```

Only `stream` and `time` are required. A **stream** is a named group of
events, usually one per plant or control system. It appears with its first
event.

| Answer | Meaning |
|---|---|
| 200 | Saved |
| 202 | Saved on this server's disk. The database gets it when it is back. In a cluster, `copied_to` names the server that has a copy meanwhile |
| 400 | At least one event is wrong, and **none** was saved |
| 503 | Not saved. Send the same events again later |

Sending an event twice is safe. Stream, time and id together identify it, and
it is stored once. The first version stays.

### Over gRPC

A connector that already sends readings over
[gRPC](https://github.com/KairoX-DB/KairoX/blob/main/docs/connectors.md) can
send events on the same connection, with `WriteEvents`. In Rust:

```rust
use kairox_connector_sdk::proto::Event;

client
    .write_events(vec![Event {
        stream: "dcs1".into(),
        time_us: 1_798_533_000_125_001, // microseconds since 1970, UTC
        id: "9f3a".into(),
        source: "Area1.Unit2.TIC101".into(),
        category: "action".into(),
        message: "Setpoint changed".into(),
        user: "asha".into(),
        ..Default::default()
    }])
    .await?;
```

It returns when the events are saved, and tries again by itself while they
can't be. The same API key and access rules apply. Alarms are sent with
[`POST /api/v1/alarms`](../alarms/#send-alarms) only.

## Find events

Open **Events**. The list shows the newest events first and updates by itself.
You can narrow it by stream, period, words in the message, source and
severity. Click an event to see everything that was sent with it.

![The Events page: a list of events, with everything that was sent with one of them on the right.](../../../assets/events/viewer.jpg)

**Search further back** reads the next part. **Download list** saves the
events you see as a CSV file.

### All events between two times

Programs ask with `POST /api/v1/events/query`. This returns every event of the
stream `dcs1` between 08:00 and 09:00, with all its fields:

```sh
curl -X POST http://localhost:8080/api/v1/events/query \
  -H "Authorization: Bearer $KAIROX_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{
    "filter": {
      "streams": ["dcs1"],
      "from": "2026-12-29T08:00:00+05:30",
      "to": "2026-12-29T09:00:00+05:30"
    },
    "limit": 1000
  }'
```

- Leave out `streams` to search every stream the key may read.
- Without `from`, the search covers the 24 hours before `to`.
- An answer holds at most 10,000 events. When its `next` is not null, send the
  same request with `"after": "<next>"` for the following ones.

`POST /api/v1/events/count` counts events, for example per hour and source.

Events that still wait for the database are found too, on the server that has
them. While the database can't be reached, a search answers 503. With
`"partial": true` in the request it answers with the waiting events instead.

All filters are on the
[add-on's API page](https://github.com/KairoX-DB/Kairox-Events/blob/main/docs/api.md);
in KairoX, put `/api/v1` before each address.

## Events on a chart

A chart shows that the level fell. The events show why.

1. Open **Query** and run a query.
2. Select **Events** above the chart.

Each event in the period of the chart becomes a line with a flag. Point at a
line to read the event:

![The cursor on the event Feed water pump P7 stopped, with its time and source.](../../../assets/events/chart-hover.jpg)

Click the line to see everything that was sent with it:

![The same chart with the details of the event on the right.](../../../assets/events/chart-detail.jpg)

Select **Events** again to hide them. Your browser remembers the choice, and
nobody else's chart changes.

![The same chart with events hidden.](../../../assets/events/chart-off.jpg)

- Too many lines? Choose streams, a source or a lowest severity above the
  chart. A chart shows at most the newest 500 events.
- When events are close together, some have no words beside them. The cursor
  still shows them.
- You see only events of the streams you may read.
- Your own remarks are [notes](../../api/annotations/), drawn as dashed lines.

## Count events like readings

KairoX also writes each event as one point to the metric **`events`**, so it
can be charted on the **Query** page and in Grafana, beside readings. The point
has the time of the event and the value 1. These fields become tags, when the
event has them:

| Tag | Example |
|---|---|
| `stream` | `dcs1` |
| `type` | `SetpointChange` |
| `category` | `action` |
| `source` | `Area1.Unit2.TIC101` |
| `severity` | `300` |
| `action` | `raised`, only for the steps of [alarms](../alarms/) |

This adds the points up to the number of events per hour, one line per type:

```sh
curl -X POST http://localhost:8080/api/v1/datapoints/query \
  -H "Authorization: Bearer $KAIROX_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{
    "start_relative": { "value": 1, "unit": "days" },
    "metrics": [{
      "name": "events",
      "tags": { "stream": ["dcs1"] },
      "group_by": [{ "name": "tag", "tags": ["type"] }],
      "aggregators": [{ "name": "sum", "sampling": { "value": 1, "unit": "hours" } }]
    }]
  }'
```

The message, user, id and attributes are not tags, because each new value would
start another series. To see them, search the events of that time.

- Two events with the same tags in the same **millisecond** are one point. For
  an exact number use `/api/v1/events/count`.
- The metric keeps its points when a stream's old events are deleted.
- Only events saved while the setting is on are in the metric. Turn it off
  under **Settings**, **Events**.
- If your plant already has a metric named `events`, turn this off, or the two
  mix. Compression rules never apply to that name.

## Who may see events

The rules under **Security**, **Metric access** cover events too. The stream
`dcs1` has the name `event:dcs1` there.

| Rule for | Covers |
|---|---|
| `event:dcs1` | One stream |
| `event:*` | Every stream |
| `*` | Every metric and every stream |

Somebody without access to a stream does not see its name, its events or how
many there are.

The metric `events` is a name of its own. A key for `event:dcs1` can't read it,
and whoever can read it sees the types, sources and number of events of **all**
streams. To limit a rule for `events` to one stream, add the tag `stream` with
the value `dcs1`.

## How long events are kept

For ever, unless you set a number of days under **Events**, **Streams**.
Older events are deleted within an hour, a whole day (UTC) at a time.

## Move events to another KairoX

Under **Jobs**, **Export data**, name the streams beside or instead of metrics.
The events and alarm steps go to a file of their own, `events.jsonl`, one per
line with all their details. **Import data** recognizes such a file by itself.

```sh
curl -X POST http://localhost:8080/api/v1/jobs \
  -H "Authorization: Bearer $KAIROX_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{ "type": "export", "events": ["dcs1"], "start": 1798482600000, "end": 1798569000000 }'
```

Importing the same file twice changes nothing. Imported events are not added to
the metric `events`; export and import that metric to have it too.

## When something fails

| What fails | What happens to events |
|---|---|
| The database | New events wait on the server's disk, 2 GB unless you change it. In a cluster another server has a copy of them. The Events page shows only these events until it is back |
| The add-on or KairoX | Senders get no answer or 503, and send the events again |
| Power of the server | Every event that was answered with 200 or 202 is still there |
| One server of a cluster with 3 copies | Saving and searching go on |
| The server's disk while the database is down | In a cluster, the server with the copy saves them. **On a single server, the events that were waiting on it are lost** |

The copy needs a second server with KairoX and the add-on, and the setting
**Copy unsaved writes to another server**, which is on by default. When no
other server can take it, the events are still accepted, and the answer says
why in `not_copied`.

Each event also stays on the server's disk for about half a minute after it
was saved, until the add-on has seen that the database really kept it.

The [test report](../../benchmarks/events-full-day/) shows what we checked, with a full
day at 130 events per second.

[Database snapshots](../../api/jobs/) contain the events. The
configuration backup does not.
