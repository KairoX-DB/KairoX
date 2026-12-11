# 0017. ISA-95 assets and compression at ingest

- Status: Accepted
- Date: 2026-12-11

## Context

Plant users think in equipment, not metric names: "the oven on line 1",
"silo 2". ISA-95 (IEC 62264) gives the standard equipment hierarchy:
enterprise, site, area, work centers (process cell, production unit,
production line, storage zone) and their work units, with ISA-88's
equipment and control modules below. KairoX needs that tree and a way to
link each asset to the series that measure it.

Plant signals are also sampled far more often than they change. Historians
(PI, Wonderware, Canary) cut storage by 10 to 100 times with exception
(deadband) and swinging-door compression, within an error band the engineer
chooses per tag.

## Decision

- **Assets live in the metadata store**, service `_assets`, one record per
  asset with its JSON. Every node sees the same tree, no new table or
  migration is needed, and the public metadata API cannot change them
  (services starting with `_` need the admin). The tree is read whole and
  checked in memory: it is thousands of assets, not millions (limit
  100,000).
- **The hierarchy is checked, not free-form.** A child is always a deeper
  level, levels may be skipped, and a work unit directly below a work center
  must be its kind (units in process cells and production units, work cells
  in production lines, storage units in storage zones). Sibling names are
  unique, so a path (`Acme/Pune/Line 1/Oven`) names one asset. Moves are
  checked for cycles.
- **Bindings, not copies.** An asset lists named bindings (`temperature`
  → metric + tag filter + unit). Data stays in its metric; the asset API
  reads the latest values, and the binding needs read access to its metric.
  Asset changes need write access; reads need read access.
- **Compression runs at ingest, per metric or prefix rule**, before the
  WAL, on the write API and connectors only. Imports, roll-ups and
  corrections store exactly what they are given. Rules are records of the
  metadata service `_compression`, changed by the admin only (they drop
  data), re-read by every node every 30 seconds and at once on the node that
  changed them.
- **The swinging door is the strict form.** A new value continues the door
  only if the line from the last stored value to it passes within the
  deviation of every value since. Every dropped value is then within the
  deviation of the line between the stored values around it, exactly (the
  textbook test only guarantees twice the deviation). Deadband drops values
  within the deviation of the last stored one (read back as steps).
- **Held values are bounded.** The swinging door holds the newest value of
  each series in memory. It is stored when the next value shows it is needed,
  after `[compression] hold_secs` (default 300), on shutdown, and when the
  rules change. Quality changes, out-of-order values, text and booleans are
  stored as they come. `max_interval_ms` forces a value at least that often.
- **State is per node and bounded** by `[compression] max_series` (default
  1,000,000); further series are stored uncompressed and counted.

## Consequences

- A crash loses at most the held value of each swinging-door series; the
  latest value of a steady series can lag queries by up to `hold_secs`.
- A series written through several ingest nodes compresses less, and the
  strict error bound holds only for the values that went through the same
  node. Shard-aware routing (phase 3 clustering) keeps a series on one node.
- A failed write after compression can drop the held value that was
  released into it; clients retry the rest as usual.
- Compression ratios are reported per metric (`/api/v1/compression/stats`,
  Prometheus `kairox_compression_*`), and a rule can be tried on stored data
  first (`/api/v1/compression/preview`).
