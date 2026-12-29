---
title: Security model
description: Access modes, the admin account, credentials and where security data lives.
---

Industrial sites working to IEC 62443,
FDA 21 CFR Part 11 or NERC CIP need identification, access control and audit
trails. KairoX has all three. By default data access starts open, so existing
clients keep working while you set it up.

## Access modes

Set with `[security] access_mode` or `KAIROX_ACCESS_MODE`.

| Mode | Data reads and writes | Use when |
|---|---|---|
| `passwordless` (default) | Open to anyone who can reach the port | Migrating existing clients; trusted networks |
| `mixed` | Open, except metrics named by an [access rule](../../security/acl/) | Protecting sensitive metrics while legacy clients keep working |
| `authenticated` | Every request needs a user, an API key or a UI session; [rules](../../security/acl/) say which metrics | Production on shared or untrusted networks |

Version and health endpoints are open in every mode so load balancers can
probe them.

## The admin account

The admin account **always** needs a password, in every mode. It protects
the security pages, API key management and password changes.

- On first start, with no password stored, the node logs a one-time setup
  token (`setup_token=...`). Enter it in the web UI, or call
  [`POST /api/v1/auth/setup`](../../api/auth/#first-start).
- Passwords are hashed with **Argon2id** (19 MiB memory, 2 iterations,
  1 lane). Hashing runs on a separate pool, at most 4 at a time, so login
  bursts cannot stall ingest.
- A successful Basic check is cached for 5 minutes. UI sessions last
  12 hours in an HttpOnly, SameSite=Strict cookie (Secure over HTTPS).
- Forgot it? See [Lost admin password](../../security/lost-password/).

## Sign-in notice and account lockout

- **Sign-in notice.** Settings > Security > *Sign-in notice* is shown on the
  sign-in page (your acceptable-use or monitoring text, several lines). With
  *Ask to accept the notice* on, people must tick "I agree"; the acceptance
  is recorded with the sign-in. API clients read the notice from
  `GET /api/v1/auth/status` (`login_banner`, `login_banner_must_accept`) and
  accept it with `"accept_banner": true` on `POST /api/v1/auth/login`.
- **Lockout.** After 5 wrong passwords within 15 minutes (sign-ins, Basic,
  electronic signatures and password changes all count) an account is
  locked for 15 minutes; its password is not even checked until then. Change
  the numbers under Settings > Security (*Lock after failed sign-ins* 0 turns
  it off). The lock is kept in the security store, so it holds on every node.
  Locks and unlocks are in the audit log (`account.lock`, `account.unlock`).
- **Unlocking.** On **Security > Users** a locked account shows *Locked until*
  with an **Unlock** button (also for the built-in `admin`); or
  `DELETE /api/v1/lockouts/<name>`. If every administrator is locked out:
  the built-in `admin` can always sign in from the server itself
  (`http://localhost:8080`; after too many wrong passwords there, one try is
  checked every 10 seconds), or run `kairox unlock <name>` on a server (it
  uses the same configuration file and is audited).

## Audit-safe changes

Settings > Security > *Refuse changes the audit log cannot record*
(`security.audit_required`, off by default): each change is recorded before
it is made, and refused with `503` while the audit log cannot be written
(for example while Cassandra is down). Data writes, queries and sign-out keep
working. Recommended for regulated sites (IEC 62443, 21 CFR Part 11). To turn
it off during an outage, set `KAIROX_AUDIT_REQUIRED=false` and restart.

## Credentials

| Where | How |
|---|---|
| REST | `Authorization: Bearer kx_...`, or Basic with `admin` or a [user](../../security/acl/#users) and their password, or Basic with any user name and an API key as the password |
| Web UI | Login form, then the `kairox_session` cookie |

## Where security data lives

Security records (the admin password hash, users, groups, rules and API key records) are JSON
values in the Cassandra table `kairos_security.kv`, read and written at
LOCAL_QUORUM in the write datacenter. With the memory backend they live in
`<data_dir>/security.json` (mode 0600).

Every node caches the records and reloads them every 30 seconds, so a key
revoked on one node stops working on every node within 30 seconds.

Changes, sign-ins and refused requests go to the [audit log](../../security/audit/).

## Defence in depth

- Security headers on every response: a Content-Security-Policy that allows
  only the server's own scripts (no inline scripts, no framing),
  Referrer-Policy `same-origin`, Permissions-Policy, X-Content-Type-Options,
  X-Frame-Options, Cross-Origin-Opener-Policy, and HSTS over HTTPS
- Changes sent by a web page must come from the server's own pages, signed in
  or not (`Origin` check besides the SameSite cookie). Behind a reverse proxy,
  pass the original `Host` header or list the public address in
  Settings > Security > *Trusted web addresses*. API keys and Basic
  credentials are not affected
- TLS for HTTP and Cassandra (see [TLS](../../security/tls/))
- A hardened systemd unit with no capabilities (see [systemd](../../install/systemd/))
- Ingest limits on name lengths and tag counts

## Added by phase

| Phase | Feature |
|---|---|
| 3 | Node-to-node mutual TLS |
| 4 | Tag conditions in ACL rules, client-certificate login, per-user query limits, electronic signatures, IEC 62443 SL2 readiness review, sign-in notice, account lockout, API key expiry, Content-Security-Policy, audit-safe changes |

LDAP and OIDC are out of scope for now.

## Audits

The [security audit reports](../../security/audits/) list the tests performed on
KairoX, what they found and how it was fixed.
