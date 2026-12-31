---
title: API keys
description: Create, use and revoke API keys for collectors, dashboards and scripts.
---

API keys let machines talk to KairoX without the admin password. Give each
collector, gateway or dashboard its own key so you can revoke one without
touching the others.

## Format and storage

- A key is `kx_` followed by 32 random bytes, encoded as text.
- It is shown **once**, when created. KairoX stores only its SHA-256 hash,
  name and permission.
- Each key has one permission: `read`, `write` or `read_write`.
- A key can be limited to metric patterns (`plant1.line1.*`), the same
  patterns as [access rules](../../security/acl/). Give collectors a key
  limited to the metrics they write. A key with no patterns reaches every
  metric.

## Create a key

In the web UI, open **Security → API keys**. Or with curl:

```sh
curl -u admin:"$ADMIN_PASSWORD" -X POST localhost:8080/api/v1/apikeys \
  -H 'Content-Type: application/json' \
  -d '{"name":"grafana-readonly","permission":"read"}'

# A collector that may only write line 1
curl -u admin:"$ADMIN_PASSWORD" -X POST localhost:8080/api/v1/apikeys \
  -H 'Content-Type: application/json' \
  -d '{"name":"line1-collector","permission":"write","metrics":["plant1.line1.*"]}'
```

## Connectors that ask

:::note
This needs KairoX 1.2.0 or later.
:::

A connector such as the [OPC UA connector](../../connectors/opc-ua/) can find
this server on the network and ask for its key, so nobody has to copy one:

1. In the connector, choose this server and press **Connect**. It shows a code
   such as `K7M-2QX`.
2. In KairoX, open **Security → API keys**. The connector is at the top, with
   the same code and the metrics it will write, for example `acme.kolkata.*`.
   It also says when the connector wants to write events and alarms.
3. Press **Accept**. The connector gets a key that may only write that.
   You can revoke it like any other key.

Accept only when both codes are the same. A request ends after 15 minutes, and
every request and answer is in the audit log.

To hide this server from the search and give out keys by hand only, turn off
**Settings → Connectors → Let connectors ask for access**
(`connectors.requests`). The search uses UDP port 8093 and stays inside one
network; from another network, type the server's address in the connector.

## Expiry

A key can stop working on a date: choose **Expires on** when creating it,
or click **Change** next to its expiry on the API keys page. The page warns
14 days before a key expires and lists expired keys. An expired key is
refused with `401` and a message that names the key and the date; the
refusal is in the audit log (`auth.failed`). A client can read its own
key's expiry from `GET /api/v1/auth/status` (`principal.expires`).

Settings > Security > *Longest API key life* (`security.api_key_max_days`,
0 = no limit) makes every new key expire within that many days. Keys that
exist keep their expiry.

```sh
# Expires at the given time (milliseconds since the epoch)
curl -u admin:"$ADMIN_PASSWORD" -X POST localhost:8080/api/v1/apikeys \
  -H 'Content-Type: application/json' \
  -d '{"name":"meter-gateway","permission":"write","expires":1798761600000}'

# Change the expiry (null: never) or the name
curl -u admin:"$ADMIN_PASSWORD" -X PATCH localhost:8080/api/v1/apikeys/<id> \
  -H 'Content-Type: application/json' -d '{"expires":1830297600000}'
```

## Use a key

```sh
# REST, Bearer
curl -H "Authorization: Bearer kx_..." localhost:8080/api/v1/metricnames

# REST, Basic (for clients that only support Basic): any user name, key as password
curl -u reader:kx_... localhost:8080/api/v1/metricnames
```

## List and revoke

```sh
curl -u admin:"$ADMIN_PASSWORD" localhost:8080/api/v1/apikeys
curl -u admin:"$ADMIN_PASSWORD" -X DELETE localhost:8080/api/v1/apikeys/<id>
```

Revocation reaches every node within 30 seconds.

## Performance

Key checks are cached in memory on each node. A benchmark in the repository
compares REST write throughput with authentication on and off.
