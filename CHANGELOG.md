# Changelog

All notable changes to KairoX are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and versions follow
[Semantic Versioning](https://semver.org/). Release process: [docs/releasing.md](docs/releasing.md).

## [Unreleased]

## [1.2.0] - 2026-12-31

### Added

- Events that wait for the database are found by searches, and in a cluster
  another server keeps a copy of them. **Export data** and **Import data** take
  events and alarms, and connectors can send events over gRPC
  ([guide](https://kairox-db.github.io/KairoX/guides/events/)).
- Roll-ups can calculate a period again when readings arrive for it late, or are
  corrected or deleted. A switch on each roll-up, off by default
  ([guide](https://kairox-db.github.io/KairoX/guides/rollups/#values-that-arrive-late)).
- Arrays: a value can be a list of up to 65,536 numbers. It is stored and returned
  as sent; aggregators leave it out
  ([guide](https://kairox-db.github.io/KairoX/guides/data-types/)).
- Type locks: a new metric can be locked to numbers, strings, true/false or arrays.
  Values of another type are refused with a message, the others are saved. Off
  unless you set it, under Assets > Type locks or `/api/v1/type-locks`. Update all
  servers of a cluster before using arrays or locks.
- AI assistants (`/mcp`) can search events, list the open alarms and read the
  history of an alarm. They also see the data types and the type lock of a
  metric, and which type each result has
  ([guide](https://kairox-db.github.io/KairoX/connectors/ai-assistants/)).
- The roll-up form asks how far back to start and in which time zone days begin.
- **Events** (optional): save and search operator actions, system messages and
  other events. An administrator installs the KairoX Events add-on on the new
  **Events** page, where it is also updated and configured. Connectors push
  events to `/api/v1/events`. Metric access rules cover them under
  `event:<stream>`; note that a rule for `*` covers events too.
  Each event is also a point of the new metric `events`, for charts (setting
  `events.metric`, on by default).
  The **Events** switch on the Query page draws each event on the chart.
- **Alarms** (needs the KairoX Events add-on): any program reports the steps of
  its alarms (raised, acknowledged, cleared and others) to `/api/v1/alarms`.
  The new **Alarms** page lists what is still open, and shows for each alarm
  how long it lasted and who acknowledged it. `/api/v1/alarms/active`,
  `/history` and `/query` answer the same for programs. KairoX only keeps the
  record and never acknowledges anything in the plant.
- A connector that asks for access can also ask to write events and alarms
  (`events`). The administrator sees it before accepting.
- **Connectors can ask for access.** A connector, such as the new
  [OPC UA connector](https://github.com/KairoX-DB/OPCUA-Connector), finds KairoX
  on the network and asks to connect. An administrator compares a code and
  presses Accept in Security > API keys; the connector then gets a key that may
  only write its own metrics. Turn it off with `connectors.requests`.

### Changed

- A query for a metric that holds numbers and other types gives one result per
  type instead of one mixed result. Metrics with one type are answered as before.
- The product is now called KairoX Historian. The name on the sign-in page, the
  browser tab, the installer and the website changes; commands, the Docker image,
  settings, the API and metric names stay `kairox`.

### Fixed

- While the database could not be reached, the Alarms and Events pages could show
  an empty list without saying why, as if no alarm were open.
- A Cassandra that stops answering (rather than being down) no longer holds up a
  request every 30 seconds for minutes. KairoX waits 2 seconds for the list of
  users and keys and then goes on with the one it has.
- Roll-ups: a run starts at a full hour, day or month. Before, the first value
  after making or editing a roll-up could cover only a part of its period.
- Roll-ups: after a pause longer than the task's start (such as a server that was
  off for two days), the time in between is calculated too.
- Roll-ups: a run while the database cannot be reached fails and is repeated
  instead of storing values from only a part of the readings.
- A reading sent twice with different values, such as a correction, could keep
  the **older** value when both waited in the write-ahead log, above all after
  Cassandra was away. The newest value now always wins.
- After a start, KairoX answers `503` with `Retry-After` until it has read its
  users and API keys from the database, and reads them within 2 seconds of the
  database being ready. Before, right passwords and keys got `401` for up to 30
  seconds, and some senders give up on that.
- Readings are no longer lost when Cassandra crashes just after it confirmed
  them. KairoX keeps them in its write-ahead log for 1 more second
  (`wal.confirm_hold_secs`) and writes them again if a Cassandra server
  restarted. Before, a crash could lose about the last 0.1 second when only
  one copy was kept. Set it to 10 to cover a power cut too. In a cluster every
  KairoX server needs this version.
- Clusters: a metric that was deleted and used again could stay invisible for up
  to 5 minutes, or longer if it got no further reading, because the other servers
  did not write its index entries again. Every server needs this version. With
  `create_schema = false`, create the table `deleted_metrics` first
  ([statement](https://kairox-db.github.io/KairoX/install/cassandra/#schema-in-brief)).
- Time-weighted averages, values at a time, interpolation and time in state no
  longer carry a value across a reading marked `bad`: the time after it counts
  as missing. Chart lines stop there too, and `bad` readings are not drawn as
  normal points.

## [1.1.0] - 2026-12-28

### Added

- **AI assistants can read KairoX** through a built-in MCP server at `/mcp`:
  find metrics, see tags and units, get latest values and run queries. They
  sign in with an API key, see only what it may read and cannot change
  anything. On by default; Settings > Web and API > AI assistants (MCP) turns
  it off. Docs: **Connect an AI assistant**, with a skill to download.
- The Linux installer asks whether to turn on Beast mode (default no;
  `--beast-mode` for scripts).
- Schedules can be paused and resumed (Jobs > Schedules, or
  `PATCH /api/v1/schedules/{id}`).
- **Beast mode** (Settings → Performance, off by default): long queries use every
  CPU core and run one after the other, so they no longer block short ones. In
  a cluster one switch turns it on for every server. The Overview shows a label
  while it is on. See the [guide](https://kairox-db.github.io/KairoX/guides/beast-mode/).
- Query Explorer: **Query time** (the work on the server) and **Response time**
  (until the chart is on the screen) in place of one number. Query answers
  carry the query time in the `Server-Timing` header.
- Docs: **Lost admin password**, how to look up the saved password or reset it
  from the server without losing data.
- **Per-series and across-series aggregation.** With the new query field
  `across_series`, the aggregators run on each series on its own, then the
  series are combined per time slot by `avg`, `min`, `max`, `sum` or `count`,
  several at once if you like, and inside each group. The answer says how many
  series fed each slot. Queries without the field, and so KairosDB clients,
  get the same answers as before. Roll-ups accept it too.
- **Across series** in the Query Explorer. New queries combine the series by
  default; links saved earlier keep mixing the readings, as they did.
- **Time-weighted average** (`twa`) in the Query Explorer and the roll-up form,
  with straight lines or steps between readings: the right average for
  compressed metrics.
- A **?** next to page titles and the harder fields (compression, bound
  series, roll-ups, queries and more) explains them in plain words with an
  example and links to the docs.
- Docs: a **Connectors** section, with a step-by-step guide to KairoX in Grafana.
- Docs: guides for the Query Explorer and roll-ups, and a rewritten
  compression guide that shows deadband and swinging door on the same
  readings and how to choose between them.

### Changed

- **New installations compress stored history once a day** (Cassandra backend).
  Values stay the same; the data takes less disk and charts over long ranges
  load faster. The Overview shows whether it is on, and a switch under Jobs >
  Compress history turns it on and off. Upgraded servers keep their schedules
  as they are.
- Aggregates over long ranges of compressed history are about 10 times faster and
  need far less memory: points are averaged (or summed, counted, ...) while they
  are read instead of being collected first. The daily average of 79 million
  readings over four years went from 20 s to about 2 s. Answers are the same.
- The join page and the sign-in page of a server in a cluster say which
  username and password to use: those of the cluster's other servers.

### Fixed

- Clusters: a schedule made or deleted on one server now counts on the others
  within 30 seconds. Before, the server that runs schedules noticed only after
  a restart.
- **New roll-up** with the aggregator `percentile` was refused by the server; it
  now uses the 95th percentile, which the task's JSON can change.
- The web UI's browser tab shows the KairoX logo.
- Metadata API, as in KairosDB: a missing key answers `404` with
  `Key not found`, and listing keys accepts `?startsWith=`.
- Memory backend: when several clients set the same metadata key at once, a
  restart could bring back a different value.
- Query Explorer: a long chart legend no longer covers the numbers below it.
- Query Explorer: with many lines, the legend is a list beside the chart with
  short names (`Pune`, not `aqms.pm10 {city=Pune}`), a colour for each line, a
  search, and buttons to hide lines or show only one.
- Charts show the date and time at the cursor.
- Query Explorer: the slot time zone list has India as `Asia/Kolkata` (it was only
  under the old name `Asia/Calcutta`). Zones can be found by country, short name
  or offset (`India`, `IST`, `+05:30`), and this computer's zone is at the top.
  Each zone shows its difference to UTC.
- Chart axes: the date no longer overlaps the time, and the text is no longer tiny
  on high-resolution screens.
- With swinging-door compression, the newest reading now shows at once on
  charts, live values and roll-ups, on every server of a cluster. While a value
  was steady or rising evenly it could be missing for up to "Store at least
  every". Deleting a metric or a time range now also drops that reading.

### Security

- Access checks look at names in a request's path the way the server reads them.
- Importing a file from job storage needs the same rights as uploading one: an
  administrator, or a user or key allowed to write every metric. A dry run
  still needs only write access.
- Changes sent by a web page at another address are refused in every access
  mode, also without a sign-in. Clients that are not web pages, and requests
  with an API key or Basic credentials, are not affected. Behind a reverse
  proxy that does not pass the `Host` header, set `security.trusted_origins`.
- In `authenticated` mode, users whose rules only let them read can no longer
  change assets, notes on every metric or metadata.
- Assets, roll-up tasks and compression rules show a user only the metrics it
  may read. In `mixed` mode, KairoX's own `_kairox.*` metrics are protected as
  soon as there is any metric access rule. Metadata services that start with
  `_` need an administrator, also to read.
- Built-in `admin` on the server itself: after too many wrong passwords, one try
  is checked every 10 seconds. Clients of a reverse proxy on the same server
  (one that sends `X-Forwarded-For` or a similar header) no longer count as
  local: the lockout applies to them, and so do required client certificates.
- Electronic signatures also cover limits, client certificate sign-in, database
  snapshot restores and compressing stored history.
- The audit log's CSV shows text that looks like a formula as plain text.
- API answers carry `Cache-Control: no-store`, and the session cookie is `Secure`
  when HTTPS ends at a reverse proxy.
- Pages for administrators say so when another user opens them by address.

## [1.0.4] - 2026-12-23

### Changed

- **Cluster → Join a cluster** lists every cluster on the network, with its
  name and servers. Choose one, type its join key, pick the role and join;
  nothing is left to do on the other server. Before, the page asked for a
  key without saying which cluster it was for. Cluster members answer the
  search on UDP 8093, and `GET /api/v1/cluster/about`, with the cluster's
  name and its servers' names and addresses, without a sign-in.
- **Start a cluster here** asks for the cluster's name.
- In a cluster, the Overview shows the cluster's name, how many nodes are up,
  the leader and the ingest rate of all nodes. Each node is listed with its
  state, role, address, ingest, CPU and memory, or when it was last heard
  if it is down; nodes with a problem come first. A server that was stopped now shows as Down instead of
  staying on Leaving, here and on Cluster > Servers.

### Fixed

- Starting a cluster no longer signs you out: the join key appears once the
  server has restarted. It showed "authentication required" until you
  reloaded the page and signed in again. Changing a server's role keeps
  sign-ins too.
- A page whose sign-in has ended shows the sign-in screen, not an error.

## [1.0.3] - 2026-12-22

### Fixed

- The Overview page's Node health counts servers, not health checks: a
  single server shows 1 Healthy (it showed 2, one each for Storage and
  WAL), and a cluster counts every member. Storage and WAL are listed as
  checks under this server.

## [1.0.2] - 2026-12-20

### Fixed

- The release build publishes the container image and attaches the install files.
  1.0.0 and 1.0.1 have no files because of this. The program is the same as 1.0.1.

## [1.0.1] - 2026-12-20

### Changed

- The install bundle's `install.sh` asks on a first install for the data
  folder, the port and whether a login is required, shows the answers and
  installs after you confirm. `--yes` skips the questions.

## [1.0.0] - 2026-12-20

### Added

- IEC 62443 SL2 gaps closed (ADR 0022): a sign-in notice
  (`security.login_banner`, optionally with "I agree"; in
  `GET /api/v1/auth/status`); API key expiry (`expires` on create,
  `PATCH /api/v1/apikeys/{id}`, `security.api_key_max_days`, a 14-day
  warning on the API keys page); account lockout after 5 failed sign-ins or
  signatures in 15 minutes (configurable, cluster-wide, audited, unlock on
  the Users page, `GET/DELETE /api/v1/lockouts`, `kairox unlock <name>`);
  Content-Security-Policy, Permissions-Policy and Cross-Origin-Opener-Policy
  headers, and an Origin check on changes made with the UI's session cookie
  (`security.trusted_origins` for reverse proxies); audit-safe changes
  (`security.audit_required`: changes are refused with 503 while the audit
  log cannot record them).
- Automatic HTTPS certificate: turn on Settings → HTTPS → Automatic
  certificate (`[http] self_signed_tls = true`, or `KAIROX_SELF_SIGNED_TLS=true`
  in Docker) and KairoX makes a self-signed certificate for its host name and
  addresses, keeps it in `<data_dir>/tls/`, logs its SHA-256 fingerprint and
  renews it before it expires without a restart. **Show certificate** in
  Settings shows the fingerprint to compare with the browser. Extra names go
  in `http.tls_names`; `[connectors] self_signed_tls` uses the same
  certificate for the connector port. Certificate files you give still take
  precedence.
- Cluster → Storage (`GET /api/v1/cluster/storage`): Cassandra snitch,
  version, datacenters, racks, nodes and keyspace replication, with advice
  (disk over 80%, replication factor against nodes, missing datacenter,
  SimpleSnitch or SimpleStrategy in a cluster). Disk use per server on the
  Servers page.
- Compress existing data: a `compress` job (and a card on Assets →
  Compression) applies a deadband or swinging-door rule to stored data,
  with a dry run; it deletes only points between two kept ones.
- Docs: Industrial features (historian, ISA-95 assets, compression), Scale
  to N nodes (HA and Extend layouts), and the cluster test report.
- Clusters (ADR 0016): `[cluster]` joins servers that share a cluster name
  and secret. They find each other by a server list, DNS, a Kubernetes
  headless Service or mDNS, gossip over the authenticated gRPC cluster port
  (8091, optional mutual TLS), and split series over 4,096 shards. Writes
  reach the server owning the series; when it is down they are kept where
  they arrived. One server holds a Cassandra lease and runs roll-ups and
  schedules. `GET /api/v1/cluster` (admin), `kairox_cluster_*` metrics, and
  Cluster pages in the UI (overview, servers, shard map).
- `storage.cassandra.read_consistency`: `local_one` for faster queries in
  the read datacenter.
- ISA-95 asset hierarchy: enterprise down to control modules, with level and
  cycle checks, free attributes and bindings from an asset to the series
  that measure it (`/api/v1/assets`); the new Assets section has the tree
  with live values, a list of bound series and the ISA-95 levels.
- Deadband and swinging-door compression at ingest, per metric or `prefix.*`
  rule (`/api/v1/compression`, admin only), with a strict error bound,
  `max_interval_ms`, held values stored after `[compression] hold_secs`,
  per-metric stats (`/api/v1/compression/stats`, `kairox_compression_*`)
  and a preview on stored data (Assets > Try a rule).
- Helm chart (`deploy/helm/kairox`): `mode: all` runs one StatefulSet of
  all-in-one nodes; `mode: cluster` runs ingest as a StatefulSet (WAL on a
  volume per pod), query as a Deployment and three coordinators as a
  StatefulSet, each role with its own ConfigMap. Services for HTTP 8080
  (queries and UI; ingest) and a headless `<release>-kairox-cluster` on
  TCP 8091 for node-to-node gRPC and discovery. Values for Cassandra
  contact points, write and read datacenters, TLS Secrets, resources, PDBs,
  probes (readiness on `/api/v1/health/check`), and pods that run as uid
  10001 with a read-only root filesystem. The `[cluster]` keys are rendered
  for the cluster release and off by default.
- Optional Kafka / Redpanda tier (`[kafka]`, crate `kairox-kafka`, ADR 0015),
  off by default. `produce`: a write is acknowledged only after the brokers
  acknowledged it; `consume`: batches are stored through the storage trait
  and the partition offset is committed only after the store accepted them
  (at-least-once; replays overwrite themselves); `both`. Records use the WAL
  codec, so value types, quality and server timestamps are kept; one
  series stays in one partition; large writes are split. Pure-Rust client
  (`rskafka`), static partition assignment by `consumer_index` (or a pod
  name in `KAIROX_KAFKA_CONSUMER_INDEX`), `kairox_kafka_*` metrics and a
  status line. Tested against Redpanda (`KAIROX_TEST_KAFKA`).
- Load generator `kairox-loadgen` (`tools/loadgen`): drives
  `POST /api/v1/datapoints` with set series, batch size, concurrency, rate
  and duration, reports points/s, latency percentiles and errors, and
  checks afterwards that exactly the accepted points are stored. Results of
  the single-node run toward 1 billion points per hour are in
  `docs/benchmarks.md`.
- `KAIROX_CASSANDRA_PASSWORD` sets the Cassandra password (for Kubernetes
  Secrets); `KAIROX_KAFKA_BROKERS` and `KAIROX_KAFKA_CONSUMER_INDEX`.
- Docs: the aggregator reference has a worked example for every aggregator
  (query, sample input and the result from a real server, checked against
  KairosDB 1.3.0), and Writing data explains series identity and duplicate
  points.
- One-step Linux install: each release has `kairox-<version>-linux-<arch>.zip`
  with the KairoX image, a Compose file and `install.sh`, which installs
  Docker when missing, starts KairoX with Cassandra 5.0, waits until both are
  healthy, sets a generated admin password, creates an API key and prints
  the address and credentials. `kairoxctl` manages the install; running a
  newer `install.sh` upgrades in place.
- Releases are built by publishing a GitHub Release: the tag is the version,
  stamped into the binaries, image and bundles at build time.
- Annotations: notes on a moment or span, on one metric or all, with labels
  and series tags (`/api/v1/annotations`); the Explorer draws them on the
  chart, has a Note button, and its table shows text and boolean values.
- Corrections that keep originals: `POST /api/v1/datapoints/corrections`
  replaces values and records the old ones with who, when and why;
  `.../corrections/query` reads the history.
- Source and server timestamps: a value can carry a server timestamp
  (fourth element or `server_timestamp`), optionally stamped with the receive
  time (`stamp_server_time`); `include_server_time` returns it; exports keep it.
- String, boolean and state values: write `true`/`false` or text such as
  `"RUNNING"`; `"type": "string"` keeps numeric strings as text. Stored in
  the WAL, memory and Cassandra; exports keep the type; the Explorer plots
  states as steps.
- Historian aggregates: `twa` (time-weighted average), `interpolate`,
  `at_time` and `duration_in_state`, with linear or step interpolation.
- Users and groups: local accounts (administrator or user) that sign in to
  the UI or use HTTP Basic, managed under Security > Users and Groups.
- Metric access rules: a user or group may read, write or both on metrics
  matching an exact name, `prefix.*` or a glob. Mixed mode protects only
  metrics a rule names; authenticated mode allows only what rules grant.
  `POST /api/v1/acl/check` (and Test access in the UI) explains an answer.
- API keys can be limited to metric patterns.
- Audit log: changes, sign-ins, failed sign-ins and refused requests, in
  `kairos_security.audit_log` (`audit_retention_days`, default 365) or a
  rotated file on the memory backend; `GET /api/v1/audit` and Security >
  Audit log with filters and CSV download.
- Security is a section with a side menu, one sub-page per part.
- Settings page and API: every server setting can be viewed and changed in
  the web UI (admin only), one side-menu page per group, with search, plain
  help text, defaults, "changed" badges, reset to default, validation with
  per-field messages and a "restart required" banner. `GET /api/v1/settings`
  serves the schema and current values (secrets masked), `PATCH` checks and
  saves (all or nothing), `POST /api/v1/settings/reset` restores defaults,
  `POST /api/v1/settings/actions/{id}` runs a section button such as
  "Test connection" for job storage with unsaved values. Changes are saved
  per node in `<data_dir>/settings.json`; precedence is defaults < config
  file < UI changes < environment variables. Query slots, the query wait
  limit and the clock drift threshold apply at once; the rest on restart.
- Job files in object storage: set `[jobs] storage` to `s3://bucket/folder`,
  `az://container/folder`, `gs://bucket/folder` or a directory, with
  credentials in `[jobs.storage_options]` or the provider's environment
  variables (`KAIROX_JOBS_STORAGE` overrides the location). Finished files
  are uploaded there, downloads stream from there and expiry deletes them.
  `GET /api/v1/jobs/storage/test` (admin) writes, reads and deletes a test
  file and says what is wrong in plain words (bucket not found, access
  denied, cannot reach the service). Jobs show their `location`.
- Encrypted exports: give an export (or an export schedule) a `passphrase`
  and its files are encrypted (`.kxenc`, AES-256-GCM in 64 KiB chunks under
  an Argon2id key). Imports recognise encrypted files and take the
  passphrase in the `X-Passphrase` header; a missing or wrong passphrase is
  refused with a clear message. An `import` job can read a file straight
  from job storage (`{"type": "import", "source": "<job id>/<file>"}`).
- Connector API: a gRPC endpoint (`kairox.connector.v1`, `proto/`) for
  out-of-process connectors, off by default (`[connectors] enabled`, listen
  `127.0.0.1:8090`, optional TLS). Connectors authenticate with an API key
  with write permission; batches are acknowledged one by one (OK, RETRY when
  storage is unavailable, REJECTED when invalid) and go through the same
  ingest path as `POST /api/v1/datapoints`. `kairox-connector-sdk` is the
  Rust client: connect, send, flush; batching, backpressure, retries and
  reconnect; a `random_walk` example. `kairox_connector_*` metrics.
  Connectors send boolean and text values and server timestamps, and metric
  access rules apply to them as to REST writes.
- Import from KairosDB: an `import_kairosdb` job copies a KairosDB 1.x
  keyspace (same or another Cassandra cluster) into KairoX, with prefix and
  time filters, renaming and a dry run; also on the Jobs page.
- Query cache: `cache_time` works as in KairosDB. Reads are cached per metric,
  range as written, time zone and tags, in memory up to `query_cache_points`
  (default 2 million). Deletes drop the metric's entries.
- Kill query: `GET /api/v1/queries` lists running queries and
  `DELETE /api/v1/queries/{id}` cancels one (admin). Cache counters in `/metrics`.
- One query reads at most 16 of its metrics at once.
- Split reads (opt-in): `split_reads = true` under `[storage.cassandra]`, or
  `"split_reads": true` in a query, reads each series as `split_slices` time
  slices side by side and joins them in order before aggregating. All golden
  cases give the same answers on Cassandra with it off and on.
- 128 more golden cases recorded from KairosDB 1.3: ten meters on two sites
  and three feeders, with tag filters, group by (tag, several tags, time,
  value, bin, tag + time) and aggregators in combination, partial ranges, a
  time zone and a three-metric query. `energy_meter.py --meters 10` makes a
  ten-meter month for benchmarks.
- Query replies are built without copying every value array twice (the same
  bytes as before, measured on 17 queries); less CPU and memory on big replies.
- Queries read the metrics of one query, and the 3-week rows of one series,
  side by side, with 20,000-row pages. A month of 5 metrics went from about
  1.6 s to 0.23 s on the test server. `tests/bench/compare_kairosdb.py` times
  KairoX against KairosDB 1.3 on the same Cassandra.
- A new web UI design (docs/design-spec.md): a glass theme in lavender, pink-red and
  orange with dark and light modes, a top menu, a full-screen sign-in page, and
  pages that fit the window. A new Overview page shows ingest and query load and
  the host's CPU, memory and disk, from the new `GET /api/v1/stats`. The query
  explorer moved to `/query` with a collapsible query panel, searchable pickers,
  repeatable Group by (tag, time, value), Aggregators and Tags rows, an
  aggregator picker and a time-range menu.
- Background jobs (`kairox-jobs`, ADR 0011) with a Jobs page in the UI:
  exports to JSON lines (KairosDB's export format), CSV or Parquet with
  zstd or gzip and a checksum manifest; imports of those files, KairosDB
  export files and write bodies, with a dry run and an error report; an
  encrypted configuration and security backup (AES-256-GCM, Argon2id) with
  a preview before restore. Jobs run at low priority, can be cancelled,
  survive restarts and are deleted after 7 days. New `[jobs]` settings and
  `<keyspace>.jobs` table.
- Rollups: KairosDB's roll-up task API (`/api/v1/rollups`), a timer that
  runs them (`[jobs] run_rollups`) and a Rollups page in the web UI.
- KairosDB metadata API (`/api/v1/metadata/...`, stored in
  `<keyspace>.metadata`) and features API (`/api/v1/features`).
- The six remaining KairosDB 1.3 aggregators, `filter`, `gaps`, `save_as`,
  `score`, `sma` and `trim` (all 21 now), and `group_by` time, value and
  bin, checked by 21 new golden cases recorded from KairosDB 1.3.0.
  `save_as` needs write access.
- Schedules (ADR 0012): repeat an export or a configuration backup every N
  hours, from the Jobs page or `/api/v1/schedules`.
- Cassandra 5.0.7+ backend (`kairox-storage-cassandra`): schema creation,
  series and tag index (roaring bitmaps), 3-week point rows, deletes, lazy
  connect so a node starts while Cassandra is down. Passes the conformance suite.
- Binary write-ahead log: 64 MiB segments, CRC32 per record, group commit
  with fsync, torn-tail repair, checkpoint, disk budget with 503 backpressure.
- `BufferedStore`: writes acknowledged after the WAL, background flush into
  the backend with circuit breaker, replay after restart or outage.
- `POST /api/v1/datapoints/query/tags`, `POST /api/v1/datapoints/delete`,
  `DELETE /api/v1/metric/{name}`, `GET /api/v1/tagnames`, `GET /api/v1/tagvalues`,
  `GET /api/v1/health/status`, `?prefix=` on `metricnames`.
- Aggregators `dev`, `diff`, `div`, `first`, `last`, `least_squares`,
  `percentile`, `rate`, `sampler`, `scale` (15 in total).
- Calendar-aware sampling (days, weeks, months, years) and `time_zone`.
- `[wal]` config section; `KAIROX_CASSANDRA` env var.
- CI job running the backend and end-to-end tests against Cassandra 5.0.7.
- Benchmarks: aggregators, WAL group commit, Cassandra ingest throughput,
  REST writes with authentication on and off.
- Golden tests: 43 cases recorded from KairosDB 1.3.0 and replayed on every
  test run (`tests/golden`).
- Security: mandatory admin password (Argon2id) set with a one-time setup
  token from the log; 12-hour UI sessions; API keys (`kx_` + 32 random
  bytes, stored as SHA-256) with read, write or read_write; access modes
  `passwordless`, `mixed`, `authenticated`. Records live in
  `kairos_security.kv` (Cassandra) or `<data_dir>/security.json` (memory).
- `GET/POST /api/v1/auth/*`, `GET/POST /api/v1/apikeys`,
  `DELETE /api/v1/apikeys/{id}`.
- TLS: `[http.tls]` (HTTPS, certificate reloaded on SIGHUP),
  `[storage.cassandra.tls]` with optional client certificate and
  `verify_hostname`. rustls with the aws-lc-rs provider.
- Web UI: query explorer with tag filters, group by, the aggregator chain,
  time zone, uPlot charts, table view and shareable URLs; first-start setup,
  login, API key and password pages. The server serves the built UI from
  `[http] ui_dir` (default `/usr/share/kairox/ui`).
- `KAIROX_ACCESS_MODE` and `KAIROX_UI_DIR` env vars; systemd `ExecReload`.
- Dead-letter directory (`<wal dir>/dead-letter/`): a batch the backend
  keeps rejecting while healthy is set aside instead of stalling ingestion.
- Ingest limits: metric names, tag names and tag values up to 4,096 bytes,
  at most 256 tags per series.
- Security headers on every response (`X-Frame-Options`, `nosniff`,
  `Referrer-Policy`, HSTS on HTTPS).
- `GET /metrics` in Prometheus text format: writes, points, queries,
  rejected queries, clock drift, WAL backlog, backend state.
- Query slots (`[http] max_concurrent_queries`, `query_queue_timeout_secs`):
  heavy queries wait for a slot or get 503 and never hold up writes.
- `[http] admin_listen`: serve the web UI and the login and API key
  endpoints on a separate port that can be firewalled off.
- Clock drift warning: points timestamped more than `max_clock_drift_secs`
  ahead of the server clock are counted and logged once a minute.
- `LICENSE` (Apache-2.0); benchmark baselines in `docs/benchmarks.md`.
- OpenAPI 3.1 spec at `GET /api/v1/openapi.json` and in `docs/openapi.json`
  (a test keeps it current); the UI's API types are generated from it
  (`npm run gen:api`).
- `tests/golden/record-in-docker.sh` re-records the KairosDB 1.3 golden
  cases from KairosDB in Docker; a monthly workflow runs it.
- Data quality per value (`good`, `uncertain`, `bad`, or an OPC UA
  StatusCode) on ingest, stored in the WAL (record version 2) and in
  Cassandra (in the value's flags byte; older values read as good).
  `include_quality` on raw queries; aggregators leave out bad values; the
  query explorer table marks bad and uncertain values.

### Changed

- The write-ahead log catches up into Cassandra faster: each server writes
  up to 8 chunks at once (new setting `wal.flush_concurrency`, 1 to 64),
  still acknowledged in log order. After the 280,000 points/s gate the
  catch-up took about 30 minutes instead of 40.
- Accounts are locked for 15 minutes after 5 wrong passwords within 15
  minutes (new default; `security.lockout_failures = 0` turns it off).
  `Referrer-Policy` is `same-origin` (was `no-referrer`): other sites still
  get no Referer.
- Range aggregators without `sampling` now use 1 millisecond buckets
  (KairosDB default) instead of one bucket for the whole query.
- `PointStore::scan` takes a structured `TagFilter` and leaves out series
  with no points in range. `read_datacenter` defaults to the write datacenter.
- The in-memory backend persists through the binary WAL (was JSON lines).
- NaN and infinite values are rejected on ingest, like KairosDB 1.3.
- Unknown `/api/...` paths answer 404 JSON instead of the UI page.
- Argon2 runs on the blocking pool, at most 4 at a time.
- A missing `kairos_security.kv` table no longer stops data reads and writes.
- Time zones and calendar arithmetic use jiff with a bundled tz database
  (chrono and chrono-tz are unmaintained, RUSTSEC-2026-0543/0555).
- Bucketing matches KairosDB 1.3.0 (found by the golden tests): buckets
  count from the start of the query start's day, week, month or year in the
  query time zone; output timestamps follow `align_start_time` /
  `align_end_time`, else the first point of the bucket (`last`: the last);
  `sample_size` counts points after `limit`; `least_squares` follows Apache
  Commons `SimpleRegression`.
- Cargo workspace with 11 `kairox-*` crates, seeded from the kairos-rs prototype.
- KairosDB-compatible REST API: `POST /api/v1/datapoints` (JSON, gzip),
  `POST /api/v1/datapoints/query`, `GET /api/v1/metricnames`, `version`, `health/check`.
- Query engine with tag filters, group by tag, and `sum`, `avg`, `min`, `max`, `count`.
- Async storage traits (`SeriesIndex`, `PointStore`, `MetaStore`), conformance
  suite, and an in-memory backend with a JSON write-ahead log.
- ACL metric-pattern matcher.
- Web UI shell (React, TypeScript, Vite, Tabler) with a query explorer.
- Linux deployment: Docker image, docker-compose with Cassandra 5.0.7,
  hardened systemd unit, `/etc/kairox/kairox.toml` config.
- CI on Ubuntu (fmt, clippy, tests, cargo-deny, frontend, Docker build).
- Docs: feature list, architecture, roadmap, development plan, ADRs 0001 to 0009.

### Removed

- The telnet protocol (`put`, `putm`, `version`, `exit`, `auth`, port 4242,
  `[telnet]` config, `KAIROX_TELNET_LISTEN`). REST is the only core ingest
  path (ADR 0010). A `[telnet]` section now stops the server at start-up.

### Fixed

- A job file (database snapshot, export) on one server's disk now downloads
  and restores from any server in the cluster: the server you use fetches
  it from the holder over the cluster gRPC port (new `ReadJobFile` call,
  chunked, size and SHA-256 checked) and says so plainly if that server is
  down. The Snapshots page shows where each file lives.
- In a cluster without shared job storage, every server lists finished jobs
  (picked up from the shared records within about 30 seconds) and names the
  server holding a job's files (`node`); downloads and restores elsewhere
  say which server to use, and the Snapshots page suggests shared storage.
- The data folder is created with mode 0750 (no access for others, as the
  IQ check requires) by the release bundle installer, the Docker image and
  the systemd unit; the installer fixes it on upgrade, and KairoX removes
  access for others from its data folder on every start.
- A fresh install can restore a database snapshot taken elsewhere: upload
  the `.kxsnap` file on Jobs > Database snapshots
  (`POST /api/v1/jobs/snapshots/upload`); it is checked completely before it
  is listed. Size limit `jobs.snapshot_upload_max_gb` (default 50 GB).
- The security policy (electronic signature switches, password length,
  session limits, lockout, sign-in notice, API key life, audit-safe changes)
  applies to every server of a cluster: it is kept in the shared security
  store like users and access rules, not per server in `settings.json`.
  Existing per-server values are copied there on upgrade.
- Queries no longer fail with 503 while Cassandra is down: they answer with
  the points still in the write-ahead log, marked with the response header
  `X-KairoX-Partial: storage-unavailable` and a warning in the Query explorer.
- Every web UI page needs a sign-in in every access mode (passwordless and
  mixed mode showed the pages to anyone). The endpoints only the UI uses,
  `/api/v1/jobs*` and `/api/v1/stats`, now need a signed-in user or an API
  key too; the data API still follows the access mode.
- A query with a time, value or bin grouper that matches no data returns no
  results, as KairosDB does (it returned one empty result).
- A clean stop stores the write-ahead log before exiting; points the server
  had accepted reached Cassandra only after its next start.
- The write-ahead log survives a full disk: a record cut short is removed
  and writing resumes when there is space (the writer used to stop for good).
- A write for a series whose owner vanished from the network waits at most
  2 s (was 10 s); the owner is then skipped until it is marked down or back.
- Queries while Cassandra is unreachable answer 503 "retry" instead of 500.
- A write the write-ahead log cannot take (disk full, a failed write)
  answers 503 "retry" instead of 500.
- An overloaded Cassandra no longer sends batches to the dead-letter
  directory. Timeouts and "overloaded" only delay a batch; only a batch
  Cassandra rejects is set aside (found by the 280,000 points/s gate, which
  set aside 28,714 of 504,000,000 points).

[Unreleased]: https://github.com/KairoX-DB/KairoX/compare/v1.2.0...main
[1.2.0]: https://github.com/KairoX-DB/KairoX/releases/tag/v1.2.0
[1.1.0]: https://github.com/KairoX-DB/KairoX/releases/tag/v1.1.0
[1.0.4]: https://github.com/KairoX-DB/KairoX/releases/tag/v1.0.4
[1.0.3]: https://github.com/KairoX-DB/KairoX/releases/tag/v1.0.3
[1.0.2]: https://github.com/KairoX-DB/KairoX/releases/tag/v1.0.2
[1.0.1]: https://github.com/KairoX-DB/KairoX/releases/tag/v1.0.1
[1.0.0]: https://github.com/KairoX-DB/KairoX/releases/tag/v1.0.0
