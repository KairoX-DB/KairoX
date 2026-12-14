---
title: Hardening
description: Checklist to secure a KairoX server before go-live (IEC 62443 SL2 readiness).
---

KairoX starts in a KairosDB-compatible way: open data API, plain HTTP. That
is right for a migration on a trusted network and wrong for production on a
shared plant or office network. Work through this list before go-live. Each
item names the setting (all on the **Settings** page unless marked
*config file*) and the IEC 62443-4-2 requirement it supports
([requirement mapping](https://github.com/KairoX-DB/KairoX/blob/main/docs/security/iec62443-4-2-sl2.md)).

## Checklist

| # | Do this | Where | Supports |
|---|---|---|---|
| H1 | Serve HTTPS | `http.tls.cert_file`, `http.tls.key_file`, or a TLS-terminating proxy on the same host | CR 3.1, 4.1 |
| H2 | Require sign-in | `security.access_mode = authenticated` (or `mixed` while old clients move to API keys) | CR 1.1, 2.1 |
| H3 | Use named accounts | Create a user per person (**Security > Users** (see [users and groups](/security/acl/)), with full name); keep the built-in `admin` for recovery, store its password offline | CR 1.1 RE1 |
| H4 | Separate the networks | Firewall 8080 to clients; `http.admin_listen` (e.g. `127.0.0.1:8081` or a management VLAN) for the UI and account pages; keep connectors on 127.0.0.1:8090 unless they run elsewhere; 8091 (cluster) and 9042 (Cassandra) only between servers | CR 5.1 |
| H5 | Give clients least privilege | One API key per client, read-only unless it writes; metric access rules for sensitive metrics | CR 2.1 |
| H6 | Secure the cluster port | `[cluster] secret` (random, 32+ characters, from `KAIROX_CLUSTER_SECRET`); `[cluster.tls]` with a private CA for mutual TLS | CR 1.2, 3.1 |
| H7 | Protect Cassandra | Cassandra authentication with a `kairox` role that is not a superuser; TLS (`[storage.cassandra.tls]`); separate operator accounts for Cassandra admins; regular snapshots | CR 3.9, 4.1, 7.3 |
| H8 | Encrypt disks | Volume encryption for Cassandra data, the WAL and the jobs folder (LUKS, cloud disk encryption) | CR 4.1 |
| H9 | Set sign-in rules | `security.password_min_length` (12 or more), `security.session_idle_minutes` (15 to 30), `security.session_max_hours` (8 to 12) | CR 1.7, 2.5, 2.6 |
| H10 | Turn on electronic signatures where required | **Settings > Electronic signatures** ([electronic signatures](/security/signatures/)) (21 CFR Part 11 / Annex 11 sites) | CR 2.12 |
| H11 | Keep the audit log | `security.audit_retention_days` to your record-keeping rule (default 365); pull `GET /api/v1/audit` into your SIEM or export CSV regularly | CR 2.8, 2.9, 6.1 |
| H12 | Run with least privilege | The packaged systemd unit (no capabilities, read-only system, private tmp) or the container as non-root with a read-only root file system | CR 7.7 |
| H13 | Keep off what you do not use | Connectors, cluster, Kafka, schedules are off by default; leave them off | CR 7.7 |
| H14 | Protect backups | Configuration backups need a passphrase (store it apart from the files); restrict the object-store bucket to the KairoX identity | CR 7.3, 4.1 |
| H15 | Watch it | Scrape `/metrics`; set Monitor alerts for WAL usage, Cassandra errors and failed sign-ins | CR 6.2 |
| H16 | Patch | Subscribe to KairoX releases; check `sha256` files of downloads; update Cassandra and the OS on your normal cycle | CR 3.4 |
| H17 | Sync clocks | NTP/chrony on every server; KairoX warns above `http.max_clock_drift_secs` | CR 2.11 |

## Check it

After hardening, from a client machine:

```sh
# No anonymous reads (expect 401):
curl -s -o /dev/null -w '%{http_code}\n' https://historian.example:8080/api/v1/metricnames
# Security headers:
curl -sI https://historian.example:8080/ | grep -iE 'strict-transport|x-frame|nosniff|referrer'
# The admin port is not reachable from the client network (expect a timeout):
curl -m 5 https://historian.example:8081/ || echo blocked
```

The [validation package](https://github.com/KairoX-DB/KairoX/blob/main/docs/validation/README.md) has an OQ script that
runs these checks and more against a test server.

## Known limits

Read the open gaps (G1 to G9) in the [requirement mapping](https://github.com/KairoX-DB/KairoX/blob/main/docs/security/iec62443-4-2-sl2.md#gaps-and-proposed-fixes)
before an assessment: no login banner, no account lockout, no API key
expiry, no Content-Security-Policy header yet, and Kafka without TLS.

The threat model behind this list is in the source repository:
[docs/security/threat-model.md](https://github.com/KairoX-DB/KairoX/blob/main/docs/security/threat-model.md).
