# 0028. Roll-ups that follow late values

- Status: Accepted
- Date: 2026-12-29
- Extends: 0013

## Context

A roll-up run stops at the period still open. Readings that arrive later for a
closed period (a logger that was offline), corrections and deletes never
reached its value.

## Decision

- **A switch on each task**, `recalculate_late`, off by default. Off, a task
  leaves no trace in the write path.
- **Notes, written where writes reach the backend.** `LateNotes` wraps the
  backend below the write-ahead log, so the API, Kafka, imports and replayed logs
  all pass it. After storing a batch it notes each closed period the batch
  touched: part of the task, start, end, time, unique id. The log marks the batch
  done only after that, so a crash repeats both. When the log writes readings
  again because Cassandra restarted (ADR 0027), their notes are written
  again too. Deletes are not in the log and are noted before and after.
- **Notes live in the `metadata` table**, service `_late`, one service key per
  reader (today the task id). Several readers can watch one metric without
  depending on each other.
- **A node does not repeat a note for 20 s; a note is removed only when it is
  60 s old.** A reading stored without a note of its own is therefore always
  covered by a note that is still there. The reader removes the ids it read,
  never "the period", so a note written meanwhile stays.
- **The node that runs the tasks recalculates** periods that have been quiet for
  60 s, or have waited 10 minutes. It writes only values that differ and removes
  those whose readings are gone.
- **A value depends only on its own period**, whatever led to its calculation.
  Aggregators that look at neighbouring points also read the period before, one
  period at a time. What cannot be repeated that way is refused when saving:
  samplings counted from the start of the query (5 hours, 2 days), `limit`,
  time, value and bin groups, `align_end_time`.
- **Nodes read the list of tasks every 10 s.** A task just switched on starts from
  its beginning after 30 s, when all nodes watch for it. Until a node has read the
  list once, its writes stay in the log.

## Consequences

- A period is recalculated for all series of the metric, not only the late one.
- Readings on time cost one comparison with the start of the open period.
  Readings that cross the end of a period on their way are noted, so the period
  that just ended is often calculated twice.
- The clocks of the nodes may differ by at most a few seconds (5 s for readings
  at the very end of a period).
- Deleting readings deletes their roll-up values. Automatic retention (#97) must
  delete below `LateNotes`, or it would empty the roll-ups.
- Compressing stored history removes points without leaving notes.
