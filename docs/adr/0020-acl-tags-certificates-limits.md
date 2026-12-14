# 0020. Series-level access, client-certificate login, per-caller limits, Kafka TLS and SASL

- Status: Accepted
- Date: 2026-12-14

Extends 0006 and 0014 (security model, users, groups, rules, audit) and 0015
(Kafka tier).

## Context

Phase 4 hardens KairoX for plants that share one historian between teams,
sites and machines:

- Rules per metric (0014) are too coarse when one metric holds every site's
  data (`temperature{site=...}`): a team must see only its own series.
- Machines (collectors, gateways) often have certificates from a plant PKI
  and no good place to keep a password or API key.
- One heavy user or a runaway collector can starve everyone else.
- The Kafka tier (0015) only spoke plaintext without authentication, which
  managed Kafka services and secured Redpanda clusters refuse.

The product rules apply: safe defaults, everything in the UI, nothing that
weakens the existing access modes or the audit log, no extra containers.

## Decision

### Rules with tag conditions

A rule (user, group) or API key rule may carry tag conditions,
`site=plant1|plant2, line=a`: the rule then applies only to series whose
tags match every condition (any listed value). Grants are a union, as
before: a rule without conditions on a metric grants every series.

Enforcement is in one place for reads: `kairox_storage::scope::ScopedStore`
wraps the store for callers with conditional rules and narrows scans,
series lookups, metric and tag listings and deletes. Writes, corrections and
connector batches are checked series by series and refused whole (nothing
is half written). Such callers bypass the query cache, which holds what
other callers read. Exports are narrowed or refused; asset values and
correction history are filtered. Callers without conditions take the old
path unchanged.

### Client-certificate login

The HTTPS listener asks for client certificates signed by a CA that an
administrator uploads on **Security → Certificates** (record `certauth`,
shared by every node, applied to the listener within seconds). TLS checks
the chain and validity; a verified certificate maps to a local user or an
API key (`certmap/<id>`) by full subject or common name, by subject
alternative name, or by SHA-256 fingerprint (fingerprint wins over subject,
subject over alternative name). Modes:

- `off` (default): no certificate is asked for.
- `optional`: a mapped certificate signs the client in; passwords, sessions
  and API keys keep working and take precedence when present.
- `required`: every API request from the network must carry a trusted
  certificate; the UI's files, version, health and sign-in status stay open
  so the UI can explain, and requests from the server itself are exempt.

Guards: a mode other than `off` needs HTTPS and a CA; `required` can only be
switched on from a browser that sent a certificate (or from the server
itself), so an administrator cannot lock themselves out; the built-in
`admin` cannot be a mapping target (it signs in with its password). Mappings
of a deleted user or revoked key go with it; a disabled user's certificate
signs no one in. Every certificate sign-in is audited as `auth.certificate`
(once an hour per certificate, principal and address, since every request
carries the certificate); unmapped or refused certificates are audited as
failures (rate-limited like other refusals). Settings changes are audited as
`certauth.*`.

### Per-user, per-group and per-API-key limits

Records `limits/<user|group|api_key>/<name>` hold four optional caps:
queries at once, points read per query, query seconds, ingest points per
second. Nothing is limited by default. A user's own value wins; otherwise
the most generous value among its groups that set one (a user may do what
any of its groups allows, as with rules). The built-in `admin` is never
limited, so it can always repair a setting. Each node enforces the limits
on its own traffic (no cross-node coordination, no extra service).

| Limit | On excess |
|---|---|
| queries at once | 429 with `Retry-After: 1`, immediately (no queueing) |
| points per query | the query stops with 413 once its reads pass the limit (checked after each metric's read, before aggregation) |
| query seconds | the query is dropped and answers 504 |
| ingest points/s | token bucket per caller, one second deep; a batch may borrow ahead, a write that finds the bucket empty gets 429 with `Retry-After` = seconds until it refills; connectors get the `Retry` acknowledgement |

Every refusal counts in `kairox_limit_hits_total{limit, principal}`. When
no limit record exists, the check is one atomic load: the REST write
benchmark with authentication shows no change (docs/benchmarks.md).

### Kafka TLS and SASL

`[kafka.tls]` (`enabled`, `ca_file`, optional `cert_file`/`key_file`) and
`[kafka.sasl]` (`mechanism` = `none` | `plain` | `scram-sha-256` |
`scram-sha-512`, `username`, `password` or `KAIROX_KAFKA_SASL_PASSWORD`),
all on the Settings page with a **Test connection** action that connects
with the values on the page and names the likely cause of a failure. TLS
uses rustls with aws-lc-rs like every other client; with no CA file the
system's trusted CAs are used (managed services). PLAIN without TLS is
allowed (some test brokers) but logged as a warning.

## Consequences

- Series-level rules cost a wrapped store and no query cache for the
  callers that have them; everyone else is unaffected.
- Behind a TLS-terminating proxy, client certificates do not reach KairoX;
  certificate login needs KairoX's own HTTPS listener. The `required` mode's
  exemption for the server's own address means a local reverse proxy would
  also be exempt: do not put one in front with `required`.
- Revocation is by removing the mapping (or the CA); KairoX does not read
  CRLs or OCSP.
- Limits are per node: with N nodes behind a load balancer a caller may get
  up to N times a rate. The points limit stops a query between metric reads,
  so one huge metric is still read once before the query stops.
- The Kafka client library (rskafka) pulls in ring for its TLS feature,
  although KairoX hands it an aws-lc-rs config.
