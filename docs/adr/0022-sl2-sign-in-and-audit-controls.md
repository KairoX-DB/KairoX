# 0022. IEC 62443 SL2 sign-in and audit controls

- Status: Accepted
- Date: 2026-12-14

## Context

The IEC 62443-4-2 SL2 review ([mapping](../security/iec62443-4-2-sl2.md))
found five small gaps: no system use notification (CR 1.12, G1), API keys
that never expire (CR 1.5, G2), no account lockout (CR 1.11, G3), no
Content-Security-Policy and no second guard against cross-site request
forgery (CR 3.1, CR 2.1, G4), and changes that complete when their audit
event cannot be stored (CR 2.10, G7). The product rules apply: safe
defaults, everything on the Settings page, nothing that weakens existing
access modes, one kairox and one Cassandra per server, no sidecars.

## Decision

1. **Sign-in notice.** `security.login_banner` (a new multi-line setting
   kind, `paragraph`) is shown on the sign-in form and returned by
   `GET /api/v1/auth/status`. With `security.login_banner_accept`, login
   needs `accept_banner: true`; the acceptance is written in the
   `auth.login` audit event. Off (empty) by default.
2. **API key expiry.** Keys get an optional `expires` (ms). Expired keys
   are refused in the one place keys are checked, with a message naming the
   key and date; the middleware audits it as `auth.failed`. `PATCH
   /api/v1/apikeys/{id}` changes name and expiry. `security.api_key_max_days`
   (0 by default, so existing clients keep working) requires new and changed
   expiries within that life. The UI warns 14 days ahead.
3. **Account lockout, on by default** (5 failures in 15 minutes lock for 15
   minutes). Every password check (UI sign-in, Basic, electronic signature,
   password change) goes through one function that refuses a locked
   account without checking the password, counts a failure, and clears the
   count on success. State is a `lockout/<name>` record in the security
   store (`kairos_security.kv`), read fresh before each check of an
   existing account and written after each failure, so a cluster shares
   counts and locks without a new table or service. Names that are no
   account are counted in node memory only (the store cannot be filled with
   made-up names) and answer the same way. Locks are audited
   (`account.lock`, actor `system`); unlocks too (`account.unlock`).
   Recovery, so no one is locked out for good: locks expire; administrators
   unlock on the Users page (`DELETE /api/v1/lockouts/{name}`); the built-in
   `admin` is never locked from a loopback address (the server itself, not
   a proxy on it, known by its forwarding headers), where tries after too
   many failures are 10 seconds apart; and
   `kairox unlock <name>` on a server clears the record in the store the
   configuration names, and audits it.
4. **Browser headers and Origin check.** Every response carries
   `Content-Security-Policy` with `script-src 'self'` (the Vite build has no
   inline scripts; inline styles stay allowed because React and the charts
   set element styles), `frame-ancestors 'none'`, `data:` images (theme
   icons) and `blob:` (CSV downloads); `Permissions-Policy`,
   `Cross-Origin-Opener-Policy: same-origin`, and `Referrer-Policy:
   same-origin` (was `no-referrer`, so the UI's own requests keep a
   `Referer` as a fallback for the Origin check, while other sites still get
   none). A change without an `Authorization` header that carries the
   session cookie, and every `/api/v1/auth/*` change (login CSRF), must have
   an `Origin` (or `Referer`) whose host matches `Host`, `X-Forwarded-Host`
   or a `security.trusted_origins` entry; otherwise 403, audited as
   `access.cross_site`. Requests with neither header pass: browsers always
   send `Origin` on such requests, so they do not come from a web page.
   Since 2026-12-28 this covers every change without an `Authorization`
   header, also without the cookie (open access modes, client
   certificates). Queries sent with `POST` pass, but may not use `save_as`.
5. **Audit-safe changes.** With `security.audit_required` (off by default,
   recommended for regulated sites) the middleware writes the change's
   audit event as `pending` before the handler runs, and answers 503
   without running it when that write fails. The result event reuses the
   pending event's id and time, so it replaces it: Cassandra rows are keyed
   `(day, time, id)` (an upsert), and the file and memory stores keep the
   last event per id. Sign-out, reads and data writes are not changes in
   this sense and keep working. `KAIROX_AUDIT_REQUIRED` overrides the
   setting, to turn it off during an outage without the Settings page
   (whose own change would be refused).

## Consequences

- One extra Cassandra read per password check of an existing account (and a
  write per failure); none for sessions, cached Basic sign-ins or API keys.
- With `audit_required`, each change costs one more audit write; an event
  left `pending` means the result could not be recorded after the change
  ran (shown as "Result not recorded").
- A guesser can keep someone locked out; that is the usual trade-off of a
  lockout, bounded by the lock time, with the localhost and CLI paths for
  the built-in admin.
- Settings stay per node (G6): the sign-in notice, lockout rules and
  `audit_required` must be set the same on each node.
- Reverse proxies that rewrite `Host` need `X-Forwarded-Host` or a trusted
  origin, or UI changes are refused with a message that says what to do.
- Behind a reverse proxy on the same server, every client appears to come
  from a loopback address, so the built-in `admin` is not locked out there;
  people's named accounts still are. Use named accounts (hardening H3).
- Sign-ins are not changes: with `audit_required` they keep working when
  their audit event cannot be stored (the failure is logged), so people can
  still sign in to see and fix the outage.
