# 0012. Scheduled jobs

- Status: Accepted
- Date: 2026-12-10
- Amends: 0011

## Context

ADR 0011 left repeating jobs for later. Plants want a nightly backup of
the security setup and a daily export for other systems without someone
clicking a button.

## Decision

- A schedule (`schedule/<id>` in the job table) holds a job template,
  `every_hours` (1 to 8760) and the next run time. Every node checks every
  30 seconds and starts the jobs that are due as ordinary jobs owned by
  whoever created the schedule. Runs missed while the node was down are
  skipped, not caught up, so a long outage does not start a burst of jobs.
- An export schedule stores `lookback_hours` instead of a time range; each
  run exports the hours before it.
- A backup schedule must have its passphrase at every run, so it is stored
  in the security records (`schedule-secret/<id>`), where the password and
  API key hashes already live and the same access rules apply. It is never
  in the job table and never returned by the API.
- Only the admin manages schedules, since they run unattended.

## Consequences

- With several nodes, each node runs its own schedules from the shared
  table, so a schedule could start once per node. Until the cluster has a
  leader (phase 3), run schedules on one node: set
  `[jobs] run_schedules = false` on the others.
- 2026-12-28: every node now reads the schedule records again every 30 s
  before it looks for due runs, so a schedule made, paused or deleted on any
  node counts on the leader. New installations get one schedule by default,
  daily `pack_blocks`; whether to is decided once and recorded under
  `defaults/daily-compression` in the job table. Installations with metrics or
  job records are left as they are.
- A stored backup passphrase is a secret at rest; anyone who can read the
  security keyspace can read it and open the backups.
