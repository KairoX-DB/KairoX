# 0021. Electronic signatures (21 CFR Part 11, EU GMP Annex 11)

- Status: Accepted
- Date: 2026-12-13

## Context

Pharmaceutical and other regulated plants must show who approved a change
to GMP records, with a signature that is tied to the record, names the
signer, states its meaning and cannot be copied to another record
(21 CFR 11.50, 11.70, 11.100, 11.200; Annex 11 section 14). KairoX already
records every change in the audit log (ADR 0014); it did not ask the
person to confirm their identity at the moment of the change, and the
audit event had no place for a signature.

Part 11 also expects controls around signing: unique accounts, password
rules, session time-outs, and a record of failed attempts.

## Decision

1. **Opt-in per kind of action.** Settings `security.signatures.<kind>`
   (Settings page, section "Electronic signatures", applied at once) turn
   signing on for `corrections`, `deletes` (data points, metrics,
   annotations, assets, roll-up tasks), `settings` (server settings, alert
   and compression rules), `accounts` (users, groups, metric access rules,
   API keys) and `restores` (applying a configuration backup; a preview is
   not signed). All are off by default.
2. **Enforced in the auth middleware**, not in each handler. The
   middleware maps method and path to a kind (`kairox_api::esign::action_for`),
   so a new endpoint of a covered kind is added in one place.
3. **The signature block** is `{"password", "meaning", "reason"}`, sent as a
   `signature` member of a JSON body (removed before the handler sees the
   body) or as the `X-KairoX-Signature` header (JSON or base64url of JSON),
   for requests without a JSON body. Without one, a required action gets
   `428 Precondition Required` with `signature_required: {action, meanings}`;
   the web UI opens its signing dialog and sends the request again. Any
   API client can do the same.
4. **Signing re-checks the password** (Argon2id, like sign-in) of the
   person already signed in: the two components of 11.200(a)(1) are the
   session's identity and the password entered now. Only people sign:
   API keys and anonymous callers are refused. Meanings are a fixed list:
   Approved, Reviewed, Performed, Verified. A reason (1 to 500
   characters) is required.
5. **The signature record** holds signer, user name, full name (a new
   `full_name` on user accounts; the built-in admin signs as "Built-in
   administrator"), time, meaning, reason, the kind of action, the SHA-256
   of the change (method, path with query, body as executed) and a seal:
   the SHA-256 of all those fields. It is stored with the action's audit
   event (`signature`; a new `signature` column in
   `kairos_security.audit_log`, added with `ALTER TABLE ... ADD IF NOT
   EXISTS`), and corrections also keep it in the correction history entry.
   The audit list reports `intact` per signature (seal recomputed).
6. **Failed attempts** (wrong password, API key, bad meaning) are audited as
   `esign.failed` with outcome `denied`, every time (not rate limited).
7. **Supporting controls**, all on the Settings page and live:
   `security.password_min_length` (default 12),
   `security.session_max_hours` (default 12) and
   `security.session_idle_minutes` (default 0, off). The UI reports
   the seconds since the last key press or click (`X-KairoX-Idle`) so its
   background refreshes do not keep an idle session alive.

## Consequences

- Turning signatures on is one switch per kind; nothing changes for sites
  that do not need it.
- Signing is per request; a batch tool must send a block with each
  request, as a person's password. Automated deletes with API keys stop
  working while `deletes` signing is on; that is intended.
- The audit log is the signature store. It has no update or delete API;
  the seal shows tampering with stored rows but does not prevent a
  database administrator from deleting rows. Protecting Cassandra itself
  (access control, backups) remains the operator's job (see
  docs/security/hardening.md).
- Settings are per node (ADR 0014 pattern). In a cluster, set the same
  signature settings on every node that serves the UI or API.
- No account lockout after failed sign-ins or signatures yet (failed
  attempts are delayed 0.5 s and audited); listed as a gap in
  docs/validation.

## Update 2026-12-28

`accounts` also covers limits and client certificate sign-in, `restores`
database snapshots, and `deletes` compressing stored data. The last two are
jobs, so the middleware reads the job from the body; dry runs are not signed.
