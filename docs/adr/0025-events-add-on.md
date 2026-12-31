# 0025. Events are an add-on in a container of its own

- Status: Accepted
- Date: 2026-12-29

## Context

Plants want to keep events, such as operator actions and system messages,
beside their readings. An event is a record with many fields, not a number.
Many sites only need readings, and KairoX should stay simple to install.

## Decision

1. **Events live in their own program and repository,**
   [KairoX Events](https://github.com/KairoX-DB/Kairox-Events): an optional
   container on the same server. It saves to the Cassandra and the keyspace
   that KairoX already uses, so there is no second database, and copies and
   database snapshots cover events too.
2. **KairoX is the only door.** The add-on listens on `127.0.0.1` and accepts
   only a token it shares with KairoX, kept in `<data_dir>/events.token`.
   Senders and people use KairoX's address, sign-in and API keys at
   `/api/v1/events` and `/api/v1/alarms`. Batches get an address of their own
   later.
3. **Access uses the metric rules.** The stream `dcs1` is checked under the
   name `event:dcs1`. A rule for `*` covers events too. The steps of an alarm
   are events of its stream, so they follow the same rules. A connector that
   asks for access (ADR 0024) can ask for these rights under its prefix.
4. **The storage helper installs it**, from the web UI. The caller
   chooses a version and the disk space. Image, container name, volume and
   network are fixed, so the endpoint can't start anything else. A version
   that does not start is replaced by the one before it.
5. **Not there means 503,** never 404, so that a sender keeps its events and
   tries again.
6. **Each event is also a point of the metric `events`,** with the value 1 and
   the tags stream, type, category, source and severity (and action, for an
   alarm), so events can be
   charted beside readings. KairoX writes it after the add-on saved the
   event. Fields with many values, such as the id and message, are only in the
   full record. `events.metric` turns it off live.
7. **KairoX only stores what is pushed.** It checks no limits and raises or
   acknowledges nothing.

SQL databases were considered. They answer free searches faster, but they are
one more thing to run and don't copy themselves to other servers.

## Consequences

- The add-on has its own releases. On a server without internet its image file
  is loaded by hand first.
- In a cluster it is installed on each server that takes events.
- **Export data** writes events and alarm steps to a file of their own, page by
  page through the add-on, and **Import data** gives them back to it. Importing
  adds no points to the metric `events`. The configuration backup has no events.
- While Cassandra can't be reached, events wait in the add-on's log on one
  disk. So KairoX gives the same checked request to another server of the
  cluster (`CopyEvents`, on the authenticated cluster port, when
  `cluster.replicate_wal` is on), and that server's add-on saves it as well. An
  event is stored once, so nothing has to be matched or cleaned up later, and a
  dead server's events reach Cassandra without it. When no other server takes
  the copy, the events are still accepted, and the answer says so.
- A search finds waiting events only on the servers that have them.
- Connectors can send events over gRPC (`WriteEvents`), with the same rules.
  Alarm steps go over REST only.
