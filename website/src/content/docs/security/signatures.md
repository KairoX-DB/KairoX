---
title: Electronic signatures
description: Signing corrections, deletes, setting changes, user changes and restores (21 CFR Part 11, EU GMP Annex 11).
---

Sites that follow 21 CFR Part 11 or EU GMP Annex 11 can make KairoX ask for
an electronic signature before chosen changes. The person enters their own
password again, picks what the signature means and gives a reason. The
signature is kept with the change in the [audit log](../../security/audit/) and
cannot be changed.

## Turning it on

**Settings > Electronic signatures**, one switch per kind of action, applied
at once:

| Setting | Signed actions |
|---|---|
| Sign corrected values | Correcting stored values |
| Sign deletions | Deleting data points, metrics, annotations, assets and roll-up tasks; compressing stored history with a rule (a dry run is not signed) |
| Sign setting changes | Server settings, alert rules, compression rules |
| Sign user and access changes | Users, groups, metric access rules, API keys, limits, client certificate sign-in |
| Sign restores | Applying a configuration backup or a database snapshot (a preview or dry run is not signed) |

All are off by default. The switches apply to every server of a cluster:
they are kept with the users and access rules in the shared security store,
and other servers apply a change within about 30 seconds (the setting shows
an **All servers** badge).

Also set, under **Settings > Security**:

- **Shortest password** (default 12 characters);
- **Sign out when idle**, e.g. 15 or 30 minutes (default off);
- **Longest sign-in** (default 12 hours).

And give every person their own user account with their **full name**
(Security > Users): signatures show it, and shared accounts defeat the
purpose. The built-in `admin` account signs as "Built-in administrator";
use it only for set-up.

## Signing in the web UI

When an action needs a signature, a dialog asks for the meaning
(Approved, Reviewed, Performed or Verified), a reason (for example a change
request number) and your password. A wrong password is refused and
recorded as `esign.failed`. Cancel leaves everything unchanged.

## What is recorded

The audit event of the action carries a `signature`:

| Field | Example |
|---|---|
| `signer` | `user:jane.doe` |
| `user`, `full_name` | `jane.doe`, `Jane Doe` |
| `time` | Milliseconds since the epoch |
| `meaning` | `Approved` |
| `reason` | `CR-2041: sensor TT-101 replaced` |
| `action` | `corrections`, `deletes`, `settings`, `accounts`, `restores` |
| `change_sha256` | SHA-256 of the method, path and request body that was carried out |
| `seal` | SHA-256 of all the fields above |

The audit page shows the signature under the event's details, and marks
it in red if its seal no longer matches (the stored record was altered).
The CSV download includes it. A corrected value also keeps the signature
in its correction history.

API keys cannot sign: only a person can. While signing is on for a kind
of action, automated clients must use a user's credentials and send a
signature block, or that action is refused.

## From the API

Send the block as a `signature` member of the JSON body:

```sh
curl -u jane.doe:"$PW" -H 'content-type: application/json' \
  localhost:8080/api/v1/datapoints/delete -d '{
    "start_absolute": 0, "metrics": [{"name": "line1.temp"}],
    "signature": {"password": "'"$PW"'", "meaning": "Approved", "reason": "CR-2041"}
  }'
```

or, for requests without a JSON body (`DELETE`), as the
`X-KairoX-Signature` header holding the same JSON (or its base64url form):

```sh
curl -u jane.doe:"$PW" -X DELETE localhost:8080/api/v1/metric/line1.old \
  -H 'X-KairoX-Signature: {"password": "...", "meaning": "Approved", "reason": "CR-2041"}'
```

Without a block, the server answers `428 Precondition Required`:

```json
{"errors": ["this action needs your electronic signature (deletes require one)"],
 "signature_required": {"action": "deletes", "meanings": ["Approved", "Reviewed", "Performed", "Verified"]}}
```

`GET /api/v1/auth/status` lists the actions that need a signature on this
server under `policy.signatures_required`.

## What it does not do

- There is no account lock-out after repeated wrong passwords; failed
  attempts are slowed down and recorded. Review `esign.failed` and
  `auth.failed` events regularly.
- The seal shows that a stored signature was changed; it cannot stop a
  database administrator from deleting audit rows. Restrict access to
  Cassandra and back it up.

Design: [ADR 0021](https://github.com/KairoX-DB/KairoX/blob/main/docs/adr/0021-electronic-signatures.md).
