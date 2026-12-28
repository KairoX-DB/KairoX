---
title: Users, groups and metric access
description: Local users, groups, and rules that say who may read or write which metrics.
---

In the web UI everything on this page is under **Security**: Users, Groups
and Metric access. Administrators only.

## Users

A user signs in to the web UI with a user name and password, or sends them
with HTTP Basic auth.

- Name: 1 to 64 lowercase letters, digits, `.`, `_` or `-`. `admin` is the
  built-in account and cannot be used.
- Password: at least 12 characters, hashed with Argon2id. Users change their
  own under **Security > Your account**.
- **Administrator**: may do everything the built-in admin can, including
  this page. Leave it off for everyone who only works with data.
- **Disabled**: cannot sign in. Disabling a user, or resetting the password,
  signs them out at once.

```sh
curl -u admin:"$ADMIN_PASSWORD" -X POST localhost:8080/api/v1/users \
  -H 'Content-Type: application/json' \
  -d '{"name":"jane.doe","password":"a-long-password","groups":["operators"]}'
```

## Groups

Give a group access once and every member gets it. A user can be in any
number of groups. Deleting a group deletes its rules and removes it from
its members.

```sh
curl -u admin:"$ADMIN_PASSWORD" -X POST localhost:8080/api/v1/groups \
  -H 'Content-Type: application/json' \
  -d '{"name":"operators","description":"Line 1 operators"}'
```

## Rules

A rule grants access. It has three parts:

| Part | Values |
|---|---|
| Who | A user or a group |
| Metrics | Exact (`plant1.boiler.temp`), prefix (`plant1.*`) or any pattern with `*` (`plant*.boiler.*`, `*.energy`) |
| May | `read`, `write` or `read_write` |

There are no deny rules: what someone may do is everything their own rules
and their groups' rules allow together.

```sh
curl -u admin:"$ADMIN_PASSWORD" -X POST localhost:8080/api/v1/acl \
  -H 'Content-Type: application/json' \
  -d '{"subject":{"kind":"group","name":"operators"},"pattern":"plant1.*","permission":"read_write"}'
```

## What the access mode does with rules

| Mode | Effect |
|---|---|
| `passwordless` | Rules are kept but not enforced. |
| `mixed` | A metric is protected as soon as any rule names it; only users the rules allow (and administrators) can use it. Metrics no rule names stay open to everyone, so legacy clients keep working. |
| `authenticated` | Nothing is allowed until a rule grants it. Administrators and API keys without metric limits reach every metric. |

## Test access

**Security > Metric access > Test access**, or the API, says what a user,
an API key or an anonymous client may do with one metric, and why:

```sh
curl -u admin:"$ADMIN_PASSWORD" -X POST localhost:8080/api/v1/acl/check \
  -H 'Content-Type: application/json' \
  -d '{"subject":{"kind":"user","name":"jane.doe"},"metric":"plant1.temp"}'
# {"read":true,"write":true,"reason":"group operators may read and write 'plant1.*'"}
```

## How checks run

- A write is refused (403, or 401 when not signed in) if any metric in the
  batch is not allowed. Nothing in the batch is stored.
- A query is refused if any metric it reads, or any `save_as` metric it
  writes, is not allowed.
- Metric name lists, assets, roll-up tasks and compression rules show only the
  metrics the caller may read.
- Assets, notes on every metric and metadata belong to no single metric. In
  `authenticated` mode a user needs at least one rule that lets it write to
  change them.
- KairoX's own metrics (`_kairox.*`: notes and corrections of every metric) are
  protected in `mixed` mode as soon as there is any rule.
- Exports by a user or key with limited access must name their metrics
  (no `*` patterns). Imports need unrestricted write access.
- Rules are cached on every node and reloaded every 30 seconds, so checks
  stay off the hot path and a change reaches every node within 30 seconds.

## Tag conditions

A rule can also name tags (for example, only `site=north`). It then covers
only series that carry one of the listed values for every listed tag key:
AND across keys, OR within a key, like a query's tag filter. A rule
without tag conditions covers every series of its metrics. A rule takes at
most 16 tag keys with up to 100 values each.

Client-certificate login is described in [Authentication](../../api/auth/#client-certificates).
