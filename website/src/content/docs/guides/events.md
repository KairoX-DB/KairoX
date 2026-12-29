---
title: Events
description: Save and search what happened in the plant, such as operator actions and system messages, with the optional KairoX Events add-on.
---

A reading says **how much**: the boiler is at 412 °C. An event says **what
happened**: at 08:30 Asha changed the setpoint of TIC101 from 400 to 412.5.

KairoX saves events with an optional add-on, **KairoX Events**. Connectors
push events to KairoX, and people and dashboards search them there. KairoX
never makes events itself: it checks no limits and raises no alarms. That
stays the job of the control system.

## Install the add-on

1. Open **Events**, then **Add-on**. You need to be an administrator.
2. Leave the version at `latest` and select **Install**.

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

Connectors use the same address and API key as for readings.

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
| 202 | Saved on this server's disk. The database gets it when it is back |
| 400 | At least one event is wrong, and **none** was saved |
| 503 | Not saved. Send the same events again later |

Sending an event twice is safe. Stream, time and id together identify it, and
it is stored once. The first version stays.

## Find events

Open **Events**. The list shows the newest events first and updates by itself.
You can narrow it by stream, period, words in the message, source and
severity. Click an event to see everything that was sent with it.

**Search further back** reads the next part. **Download list** saves the
events you see as a CSV file.

Programs ask for the same with `POST /api/v1/events/query`, and
`POST /api/v1/events/count` counts events, for example per hour and source.
Both are described in the
[add-on's API page](https://github.com/KairoX-DB/Kairox-Events/blob/main/docs/api.md);
in KairoX, put `/api/v1` before each address.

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

## How long events are kept

For ever, unless you set a number of days under **Events**, **Streams**.
Older events are deleted within an hour, a whole day (UTC) at a time.

## When something fails

| What fails | What happens to events |
|---|---|
| The database | New events wait on the server's disk, 2 GB unless you change it. Searches wait until it is back |
| The add-on or KairoX | Senders get no answer or 503, and send the events again |
| Power of the server | Every event that was answered with 200 or 202 is still there |
| One server of a cluster with 3 copies | Saving and searching go on |
| **The server's disk while the database is down** | **Events that were waiting on it are lost** |

Each event also stays on the server's disk for about half a minute after it
was saved, until the add-on has seen that the database really kept it.

[Database snapshots](../../api/jobs/) contain the events. The
configuration backup and **Export data** do not.
