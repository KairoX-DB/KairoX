---
title: Auth and API key endpoints
description: First-start setup, login, password change and API key management over REST.
---

These endpoints back the web UI's setup, login and security pages. Anything
the UI does can be scripted with them.

| Method | Path | Body | Needs |
|---|---|---|---|
| `GET` | `/api/v1/auth/status` | | none |
| `POST` | `/api/v1/auth/setup` | `{"token": "...", "password": "..."}` | setup token |
| `POST` | `/api/v1/auth/login` | `{"username": "admin", "password": "...", "accept_banner": true}` | none |
| `POST` | `/api/v1/auth/logout` | | session |
| `POST` | `/api/v1/auth/password` | `{"current": "...", "new": "..."}` | admin |
| `GET` | `/api/v1/apikeys` | | admin |
| `POST` | `/api/v1/apikeys` | `{"name": "...", "permission": "read" \| "write" \| "read_write", "expires": <ms>}` | admin |
| `PATCH` | `/api/v1/apikeys/{id}` | `{"name": "...", "expires": <ms> \| null}` | admin |
| `DELETE` | `/api/v1/apikeys/{id}` | | admin |
| `GET` | `/api/v1/lockouts` | | admin |
| `DELETE` | `/api/v1/lockouts/{name}` | | admin |

## First start

With no admin password stored, the node logs a one-time token:

```text
WARN setup_token=Qm9... no admin password is set: open the web UI, or POST /api/v1/auth/setup with this token, to set it
```

```sh
curl -X POST localhost:8080/api/v1/auth/setup \
  -H 'Content-Type: application/json' \
  -d '{"token":"Qm9...","password":"a long passphrase"}'
```

The node re-reads the security store before saving, so a password already
set on another node is never overwritten. If the store cannot be read at
start (for example Cassandra is down), no token is issued until it can.

## Login

`POST /api/v1/auth/login` checks the password and sets the `kairox_session`
cookie (HttpOnly, SameSite=Strict, Secure over HTTPS) for 12 hours. The
`username` defaults to `admin`.

- **Sign-in notice.** `GET /api/v1/auth/status` returns `login_banner` (the
  text, empty for none) and `login_banner_must_accept`. When it is true,
  login needs `"accept_banner": true` (else `400`).
- **Lockout.** After `policy.lockout_failures` wrong passwords within
  `policy.lockout_window_minutes` the account is locked for
  `policy.lockout_minutes`: login answers `401` with a message that says so,
  even for the right password. `GET /api/v1/lockouts` lists locked accounts;
  `DELETE /api/v1/lockouts/{name}` unlocks one (audited as `account.unlock`).
- **Cross-site requests.** A change sent by a web page, and every login, must
  come from the server's own pages, in every access mode: a request whose
  `Origin` (or `Referer`) names another site gets `403` and is audited
  (`access.cross_site`). Queries pass, except with `save_as`. Requests with
  an `Authorization` header, and clients that send neither header, are not
  affected.

## API keys

```sh
curl -u admin:"$ADMIN_PASSWORD" -X POST localhost:8080/api/v1/apikeys \
  -H 'Content-Type: application/json' \
  -d '{"name":"plant-gateway-01","permission":"write"}'
```

The response contains the key (`kx_...`) **once**. Store it safely; KairoX
keeps only its SHA-256 hash. `expires` (milliseconds since the epoch) makes
the key stop working then; with `policy.api_key_max_days` set it is required
within that many days. See [API keys](../../security/api-keys/).

When `policy.audit_required` is true, any change (here and in every other
admin endpoint) answers `503` while the audit log cannot record it, and
nothing is changed.

## Client certificates

With HTTPS on, clients can sign in with a certificate instead of a password
or key. Set it up under **Security → Certificates**:

1. Upload the CA that signs your client certificates (PEM).
2. Map certificates to a user or an API key, by subject (`line1-collector`
   or `CN=line1-collector, O=Plant`), by an alternative name (DNS name,
   e-mail, URI, IP) or by SHA-256 fingerprint. Paste a certificate into
   **Check a certificate** to see its fields and whom it would sign in as.
3. Choose the mode:
   - **Optional**: a mapped certificate signs the client in; passwords and
     API keys keep working.
   - **Required**: every API request must carry a certificate the CA
     trusts (requests from the server itself excepted). The UI only lets
     you require certificates from a browser that sent one, so you cannot
     lock yourself out.

A certificate from another CA, or an expired one, fails the TLS handshake.
Each node applies a changed CA or mode within seconds. Certificate sign-ins
appear in the audit log as `auth.certificate` (once an hour per certificate
and client address; refusals too).

```sh
curl --cert line1.pem --key line1.key https://kairox:8443/api/v1/auth/status
```

API: `GET/PUT /api/v1/certauth`, `POST /api/v1/certauth/mappings`,
`DELETE /api/v1/certauth/mappings/{id}`, `POST /api/v1/certauth/inspect`.

## Limits

Under **Security → Limits** an administrator can cap what one user, group
or API key asks of the server. Nothing is limited until a value is set.

| Limit | When it is passed |
|---|---|
| Queries at once | `429 Too Many Requests` with `Retry-After: 1` |
| Points per query | the query stops: `413` with a message naming the limit |
| Query time (seconds) | the query stops: `504` with a message naming the limit |
| Ingest rate (points per second) | `429` with `Retry-After` (seconds until the rate allows more); connectors are told to retry |

A user's own value wins; otherwise the most generous value among its groups
applies. The built-in `admin` is never limited. Each server enforces the
limits on its own traffic. Every refusal counts in
`kairox_limit_hits_total{limit, principal}` on `/metrics`, and every change
is in the audit log (`limits.update`).

```sh
curl -u admin:"$ADMIN_PASSWORD" -X PUT localhost:8080/api/v1/limits/api_key/<key id> \
  -H 'Content-Type: application/json' -d '{"ingest_points_per_second": 50000}'
```
