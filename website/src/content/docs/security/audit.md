---
title: Audit log
description: "KairoX's audit log: who changed what, every sign-in and every refused request."
---

KairoX records an audit event for:

- every change made through the API: users, groups, rules, API keys,
  deleted metrics and data points, jobs, schedules, roll-ups, stopped
  queries and configuration restores;
- every sign-in and failed sign-in, the first-start setup and password
  changes, account locks after failed sign-ins (`account.lock`, actor
  `system`) and unlocks (`account.unlock`);
- refused requests (bad credentials or not allowed), at most once a minute
  for the same caller, path and client address, so a misconfigured
  collector cannot flood the log.

Writes and queries that succeed are not audited; use the request metrics for
those.

## What an event holds

| Field | Example |
|---|---|
| `time` | Milliseconds since the epoch |
| `actor` | `admin`, `user:jane.doe`, `api_key:6d554bc617e4`, `anonymous` |
| `action` | `auth.login`, `user.create`, `acl.delete`, `metric.delete`, `access.denied` |
| `target` | The user, group, rule, key, metric or path |
| `outcome` | `ok`, `denied`, `failed`, or `pending` (see below) |
| `detail` | `group operators may read and write 'plant1.*'` |
| `source` | Client IP address |
| `signature` | The [electronic signature](../signatures/) of a signed action, if any |

## When the audit log cannot be written

By default a change goes ahead when its audit event cannot be stored (for
example while Cassandra is down); the failure is written to the server log
as an error. With Settings > Security > *Refuse changes the audit log cannot
record* (`security.audit_required`) on, KairoX first records each change as
`pending`, refuses it with `503` (nothing is changed) when that record
cannot be stored, and replaces the pending record with the result once the
change has run. An event that stays `pending` ("Result not recorded" on the
Audit page) means the change was let through but its result could not be
written afterwards. Sign-ins, sign-out, queries and data writes are not
refused, so people can still sign in and the plant keeps its history. Turn
this on for regulated sites (IEC 62443-4-2 CR 2.10, 21 CFR Part 11).

## Where it is kept

| Backend | Storage | Retention |
|---|---|---|
| Cassandra | `kairos_security.audit_log`, one partition per day | `[security] audit_retention_days` (default 365), as a Cassandra TTL |
| Memory | `<data_dir>/audit.jsonl`, mode 0600 | Rotated to `audit.1.jsonl` at `[security] audit_file_mb` (default 64) |

Every event is also written to the server log under the `audit` target, so
it can go to a SIEM with the rest of your logs.

## Reading it

In the web UI: **Security > Audit log**, with filters for period, kind of
event, result and user, and a CSV download. Administrators only.

```sh
# The last 7 days (default), newest first, at most 500 events (up to 5000)
curl -u admin:"$ADMIN_PASSWORD" localhost:8080/api/v1/audit

# Failed and refused sign-ins in a time range
curl -u admin:"$ADMIN_PASSWORD" \
  "localhost:8080/api/v1/audit?action=auth.&outcome=denied&from=1765400000000&to=1765500000000"
```

`action` matches a prefix (`user.` for every user change); `actor` matches
exactly.
