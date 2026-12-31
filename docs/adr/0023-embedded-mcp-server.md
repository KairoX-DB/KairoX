# 0023. MCP server inside KairoX, on top of the REST API

- Status: Accepted
- Date: 2026-12-28

## Context

People want to ask AI assistants about their data. Assistants use tools
through the Model Context Protocol (MCP). The REST API already answers every
question, but its raw form suits a model badly: epoch milliseconds, unbounded
answers, and aggregators whose pooled meaning is easy to get wrong. The product
rules apply: one KairoX process per server, no sidecars, access rules that
hold everywhere.

## Decision

1. **In the server, not a separate process.** `POST /mcp` on the data
   listener. A separate bridge would be one more thing to install, secure and
   upgrade.
2. **Tools call the REST routes.** A tool call becomes requests to this
   server's own router, through the same authentication middleware, with the
   caller's `Authorization` header, address and client certificate. Access
   rules, limits, query slots and audit apply without a second copy of them.
   Session cookies are not passed on.
3. **Few tools, made for a model,** instead of one per endpoint: readable
   times, slot lengths chosen by the server, a limit on the values returned
   that is always stated, per-series then across-series aggregation by default
   (as on the Query page), and hints in errors. `run_query` takes a full
   query document for the rest.
4. **Read only.** `save_as` is refused even if the key may write. Tools that
   change data would need their own decision.
5. **No SDK.** The needed part of the protocol is small: JSON-RPC over POST
   with one JSON answer, no sessions and no streams. Revision 2026-07-28
   (stateless) and the three before it (`initialize`) are served.
6. **On by default,** since it gives nothing that REST does not give to the
   same caller. `http.mcp` turns it off live.
7. **Stricter `Origin` check.** With DNS rebinding a hostile page sends equal
   `Origin` and `Host`. `/mcp` therefore accepts a web page only from
   localhost, an IP address equal to `Host`, or a trusted web address.

## Consequences

- A change to the REST API can break a tool; `tests/api/mcp.rs` covers each.
- New protocol revisions need work here: keep the list of versions current.
- The tools for events and alarms are always listed, also without the KairoX
  Events add-on: clients may keep the list for an hour. The call then fails
  with the reason. With the database away, the alarm tools fail as well: an
  incomplete list would read as "no open alarms".
- No OAuth: assistants that accept only OAuth sign-in cannot connect to a
  server that requires a key.
- Tool answers go to the assistant's provider. The docs say so and advise a
  key limited to the metrics that may be shared.
