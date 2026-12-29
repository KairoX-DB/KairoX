# 0024. Connectors find KairoX and ask for access

- Status: Accepted
- Date: 2026-12-28

## Context

A connector needs an address and an API key. Creating a key in KairoX, copying
it and typing the address on another page is where people get stuck. The OPC UA
connector is a separate program with its own web page, often in another
network, so KairoX cannot install or configure it.

## Decision

1. **The connector finds KairoX.** Every server answers a multicast search on
   the group and port of the cluster search (ADR 0016), with its name, version
   and whether it needs a key. The question is padded so that the answer is
   not larger. Typing an address asks the same with
   `GET /api/v1/connectors/about`.
2. **The connector asks, an administrator accepts.** Anyone may ask; nothing
   is granted until an administrator accepts under Security, API keys. Both
   pages show a short code, so that a stranger's request is not accepted by
   mistake.
3. **The key is made when it is collected.** The request is stored without any
   secret: the connector proves it is the asker with a token of which only the
   hash is kept. The key may only write metrics under the prefix that the
   administrator saw.
4. **Requests live in the security store,** so any node of a cluster shows and
   answers them. They end after 15 minutes. At most 20 wait at a time, 3 from
   one address.
5. **`connectors.requests` turns it off,** live. It is on by default.
6. **Data goes over the REST API.** The OPC UA connector writes to
   `POST /api/v1/datapoints`, which takes quality and server time and is open
   wherever KairoX is, rather than over the optional gRPC port of ADR 0004.
   That port stays for connectors that want streaming.

## Consequences

- Anyone on the same network can learn that a KairoX server is there, its name
  and version. Version and access mode were already readable without signing in.
- The key travels in the answer to the connector, like every later write with
  it. Use HTTPS on networks others share.
- A server in access mode `passwordless` takes connectors without a request.
