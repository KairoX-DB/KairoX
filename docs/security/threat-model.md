# KairoX threat model

Scope: one KairoX release (the `kairox` binary, its web UI and its
configuration) with Apache Cassandra 5, as deployed by
[deploy/](../../deploy/) or the install guides. Reviewed for IEC 62443 SL2
readiness in phase 4 (December 2026). Re-read this page when a listener,
a credential or a data store is added.

## Assets

| Asset | Why it matters |
|---|---|
| Process data (points, tags, annotations, assets, corrections) | Plant records; integrity is the main concern (regulated batch records, energy billing) |
| Audit log and electronic signatures | Evidence for IEC 62443 SR 2.8 and 21 CFR Part 11; must not be altered |
| Security records (admin password hash, users, groups, ACL rules, API key hashes) | Control who reads and changes data |
| Configuration and settings, configuration backups | Change how the system behaves; backups are encrypted with a passphrase |
| Cluster secret, TLS keys, Cassandra and object-store credentials | Give access to everything else |
| Availability of ingest | Lost writes are lost plant history |

## Actors

| Actor | Trust |
|---|---|
| Operator / engineer using the web UI | Authenticated person (session cookie); may be admin |
| Integration client (SCADA, historian, scripts, Grafana) | API key or Basic; or anonymous in `passwordless` mode |
| Connector (OPC UA, MQTT, ...) | API key over gRPC |
| Other KairoX nodes | Cluster secret, optionally mutual TLS |
| Cassandra | Trusted data store, own credentials and TLS |
| Platform administrator (OS, containers, Cassandra) | Fully trusted; outside KairoX's control |
| Attacker on the plant or office network | Can reach the listeners it is not firewalled from |

## Data flows and trust boundaries

```
 [Browser / UI]  [Clients, Grafana]   [Connectors]
       | HTTPS 8080 (or admin_listen 8081)  | gRPC 8090 (TLS optional)
  =====|================|===================|======= TB1: network -> KairoX
       v                v                   v
 +-------------------------------------------------------+
 | kairox: auth middleware (sessions, keys, ACL, audit,  |
 | e-signatures) -> ingest / query / admin handlers      |
 |      | WAL (local disk)   | jobs dir, settings.json   |  TB3: process -> local disk
 +------|--------------------|---------------------------+
        | CQL 9042 (TLS opt) |               | gRPC 8091 (secret, mTLS opt)
  ======|====================|===============|========== TB2: KairoX -> peers / stores
        v                    v               v
   [Cassandra]      [S3 / Azure / GCS]   [other KairoX nodes]
                    (job files, backups)   [Kafka 9092, optional]
```

| Flow | Data | Boundary | Protection today |
|---|---|---|---|
| F1 Browser -> HTTP | UI, queries, admin actions | TB1 | TLS (rustls, TLS 1.2/1.3) when configured; session cookie HttpOnly, SameSite=Strict, Secure on HTTPS, plus an Origin/Referer check on changes made with it (CSRF); Content-Security-Policy, X-Frame-Options DENY, nosniff, Referrer-Policy same-origin, Permissions-Policy, COOP, HSTS on HTTPS; sign-in notice and account lockout |
| F2 Client -> HTTP ingest/query | Points, queries | TB1 | Access mode; API keys (SHA-256 stored), Basic; per-metric ACL; body limit 64 MiB, name/tag limits; query slots and queue timeout |
| F3 Connector -> gRPC | Write batches | TB1 | API key per call, `max_batch_points`, listens on 127.0.0.1 by default, TLS optional |
| F4 KairoX -> Cassandra | All persistent data, security records, audit | TB2 | Cassandra auth and TLS (optional, `[storage.cassandra.tls]`), LOCAL_QUORUM for security records |
| F5 KairoX <-> KairoX | Gossip, forwarded writes | TB2 | Cluster secret (>= 16 characters, required), mutual TLS optional |
| F6 KairoX -> object store | Export/backup files | TB2 | Cloud credentials; configuration backups encrypted (AES-256-GCM, Argon2id passphrase key) |
| F7 KairoX -> Kafka | Write batches | TB2 | Plain today (TLS/SASL is Track B work) |
| F8 KairoX -> local disk | WAL, jobs, settings, memory-backend security file | TB3 | File modes (security.json 0600), systemd sandbox; WAL records CRC-32 checked |

## STRIDE

Per element; "R" = residual risk after the listed controls.

| Element | Threat | Example | Controls | Residual / gap |
|---|---|---|---|---|
| HTTP listener (F1, F2) | **S**poofing | Stolen API key or password, password guessing | Argon2id hashes, 500 ms delay on failure, account lockout after `security.lockout_failures` wrong passwords (cluster-wide, audited), API key expiry and a longest key life, keys revocable cluster-wide in 30 s, audit of failed logins | A guesser can lock a person out for `lockout_minutes` (denial of service by design; the built-in admin can always sign in on the server itself). No per-client request rate limit (G5) |
| | **T**ampering | Data changed in transit | TLS when configured | Plain HTTP is the default for KairosDB compatibility (hardening guide H1) |
| | **R**epudiation | "I did not delete that metric" | Audit log of every change with actor and source IP; e-signatures for chosen actions (ADR 0021); with `security.audit_required` a change is refused while it cannot be recorded | Audit is per node settings; see G6 |
| | **I**nformation disclosure | Reading metrics without rights | Access modes, per-metric ACL, query results filtered | `passwordless` default exposes all data (H2) |
| | **D**enial of service | Heavy queries, huge bodies, slow loris | Query slots and queue timeout, body limit, `gaps` marker cap, WAL disk budget -> 503 | No per-client rate limits (Track B: per-user limits); no request timeout on slow clients (G5) |
| | **E**levation | Non-admin reaching admin routes | Route -> need table in one middleware; admin port can be split (`admin_listen`) | Covered by auth tests |
| Web UI (F1) | **T**ampering / XSS | Script in a metric or tag name | React escapes output; no inline HTML from data; Content-Security-Policy `script-src 'self'` (no inline or third-party scripts), `frame-ancestors 'none'`, X-Frame-Options | Inline styles stay allowed by the CSP (the UI sets element styles) |
| | **S**poofing (CSRF) | Malicious page posts with the cookie | SameSite=Strict session cookie; changes sent by a web page, with the cookie or without a sign-in, must carry an `Origin` (or `Referer`) of this server or a trusted address, refused and audited otherwise | A request without either header passes (browsers always send `Origin` on changes, so it is not from a web page) |
| | **R**epudiation | "I never saw the acceptable-use notice" | `security.login_banner` with `login_banner_accept`: the acceptance is in the `auth.login` audit event | |
| gRPC connector (F3) | **S**, **D** | Fake connector, oversized batches | API key per call, batch cap, localhost default | TLS optional |
| Cluster RPC (F5) | **S**, **T** | Rogue node joins, forged forwarded writes | Shared secret required; mTLS optional | Secret is static; mTLS not required by default (H6) |
| Cassandra (F4) | **T**, **I** | DB admin edits audit rows | Signature seal shows edits to signatures; Cassandra auth/TLS | Audit rows can be deleted by a Cassandra superuser (G6) |
| WAL / local disk (F8) | **T** | Corrupted or crafted segment | CRC per record, torn tails cut on open, fuzz tests (`tests/fuzz`) | Disk not encrypted by KairoX (platform's job, H8) |
| | **D** | Disk full | WAL budget -> 503 backpressure | |
| Parsers and query engine (ingest JSON, query JSON, WAL codec) | **D** (crash, hang) | Crafted input panics a handler or loops | Fuzz-style property tests with a 20 s per-request limit; overflow and an endless loop fixed in this review | Fuzzing is short and in-CI only (no corpus, no coverage guidance) |
| Object store (F6) | **I** | Leaked backup | Backups encrypted with a passphrase | Exports (CSV/Parquet) are not encrypted |
| Kafka (F7) | **I**, **T** | Sniffing or injecting batches | Network isolation | TLS/SASL pending (Track B) |
| Supply chain | **T** | Malicious or vulnerable crate | `cargo deny` in CI (advisories, licenses, sources), `Cargo.lock` committed, Dependabot | Unmaintained `chrono`/`humantime` (transitive); CodeQL alerts not reviewed here (G8) |

## Findings of this review

Fixed in phase 4:

- Query with an extreme relative start (`start_relative` near `i64::MAX`
  milliseconds) or extreme absolute times overflowed (panic in debug builds,
  wrong buckets in release). Query times are now clamped to years 1 to 9999
  and the relative-time arithmetic saturates (`kairox-query`).
- A `gaps` (or any calendar) aggregator whose sampling ran past the end of
  the calendar (for example 10^14 months) looped forever on a query thread:
  a denial of service by one request. Sampling is now limited to less than
  10,000 years and bucket stepping stops at the calendar's end.
- A damaged WAL record header could make the reader allocate up to 256 MiB
  before noticing the file is shorter; it now reads at most what the file has.
- The golden test comparison tolerated 1 ms timestamp differences
  (relative float tolerance on integers); integers are now compared exactly.

Closed in phase 4 (ADR 0022): G1 sign-in notice, G2 API key expiry, G3
account lockout, G4 Content-Security-Policy and the Origin check, G7
audit-safe changes.

Open gaps (G5, G6, G8, G9) are listed with their IEC 62443-4-2 requirement in
[iec62443-4-2-sl2.md](iec62443-4-2-sl2.md).
