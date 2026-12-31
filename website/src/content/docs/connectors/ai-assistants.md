---
title: Connect an AI assistant (MCP)
description: Ask Claude and other AI assistants about your KairoX data in plain words, through the MCP server built into KairoX.
---

Connect an assistant such as Claude to KairoX and ask in plain words:

> Which tank was fullest yesterday, and when?

The assistant finds the metric, runs the query on your server and answers with
the numbers. This works through **MCP** (Model Context Protocol), the standard
way to give AI assistants tools. The MCP server is **part of KairoX**, at
`/mcp` on the normal port, so there is nothing extra to install or run.

:::note[Coming in the next release]
Servers up to version 1.0.4 do not have `/mcp` yet. On those, use the
[skill](#the-skill), which works with the REST API.
:::

## What the assistant can do

It can **only read**. No tool writes, changes or deletes anything, even with a
key that may write.

| Tool | What it answers |
|---|---|
| `list_metrics` | Which metrics are there, and which are [locked to one data type](../../guides/data-types/#lock-a-metric-to-one-type)? |
| `describe_metric` | Which tags and data types does a metric have, and what does it measure? |
| `latest_values` | What is it now? |
| `query_metric` | Averages, peaks, totals and counts over time, per tag if you like |
| `list_assets` | Which equipment is there, and what is measured on it? |
| `list_annotations` | Which notes did people leave? |
| `search_events` | What happened: who changed a setpoint, what did the system report? |
| `list_open_alarms` | Which alarms are open now, and which has nobody acknowledged? |
| `alarm_history` | How often and how long was this alarm active, and who acknowledged it? |
| `list_aggregators`, `run_query` | Anything else the [query API](../../api/query/) can do, except `save_as` |

Each tool calls the same REST API your dashboards use. [Access
rules](../../security/acl/), query limits and the audit log apply to the
assistant as to any other client.

The three tools for [events](../../guides/events/) and
[alarms](../../guides/alarms/), and the data types, come with the first release
after 1.2.0. Events and alarms also need the add-on KairoX Events. Without it,
the assistant is told that the add-on is missing. It cannot acknowledge an
alarm.

**Tell it what your data means.** The assistant sees the units and
descriptions you enter under **Assets**. With `TT-4711.PV` bound to "Boiler 2,
outlet temperature, °C", it can answer a question about boiler 2. See
[Assets and bound series](../../guides/assets/).

## Step 1: Create a read-only key

In the KairoX web UI, open **Security → API keys** and create a key with the
permission `read`. To show the assistant only part of your data, limit the key
to some metrics, such as `plant1.*`. For events and alarms, add their streams,
such as `event:dcs1`, or `event:*` for all. An open KairoX (access mode
`passwordless`) needs no key: leave the header out below.

:::caution[The data goes to the AI provider]
What the assistant reads is sent to the company that runs it, for example
Anthropic for Claude. Limit the key to metrics and event streams you may share.
Events and alarms can hold the names of your operators. Use
[HTTPS](../../security/tls/) when the assistant is not on the same machine, or
the key travels in clear text.
:::

## Step 2: Add KairoX to your assistant

Replace the address, and `kx_...` with your key.

### Claude Code

```sh
claude mcp add --transport http kairox http://192.168.1.50:8080/mcp \
  --header "Authorization: Bearer kx_..."
```

Type `/mcp` in Claude Code to see that it is connected.

### Claude Desktop

Claude Desktop starts local programs, so a small bridge,
[mcp-remote](https://www.npmjs.com/package/mcp-remote), passes the calls on. It
needs [Node.js](https://nodejs.org/). Open **Settings → Developer → Edit
Config**, add this and restart Claude Desktop:

```json
{
  "mcpServers": {
    "kairox": {
      "command": "npx",
      "args": [
        "-y", "mcp-remote", "http://192.168.1.50:8080/mcp",
        "--allow-http", "--header", "Authorization:${KAIROX_AUTH}"
      ],
      "env": { "KAIROX_AUTH": "Bearer kx_..." }
    }
  }
}
```

Leave out `--allow-http` when your address starts with `https://`.

### Other assistants

Any assistant that supports MCP over **Streamable HTTP** works. It needs the
address `http://<server>:8080/mcp` and the header `Authorization: Bearer
kx_...`. Many read a file like this:

```json
{
  "mcpServers": {
    "kairox": {
      "type": "http",
      "url": "http://192.168.1.50:8080/mcp",
      "headers": { "Authorization": "Bearer kx_..." }
    }
  }
}
```

An assistant that runs in the cloud, such as claude.ai in the browser, cannot
reach a server inside your network.

## Step 3: Ask

- "What metrics do you see in KairoX?"
- "What is the level of every tank right now?"
- "Compare the daily energy use of line 1 and line 2 for last month."
- "The temperature of boiler 2 jumped this morning. When, how high, and did anyone leave a note?"
- "Which alarms are open, and which has nobody acknowledged?"
- "How often was LIC101.Low active this month, and how long did it take to acknowledge it?"
- "What did the operators change on boiler 2 in the hour before the level fell?"

Say your time zone, or the assistant may answer in UTC. For numbers that
matter, ask which query it ran and check it on the **Query** page.

## The skill

A **skill** is a page of instructions that teaches an assistant how to work
with KairoX: look names up first, summarise each series before combining them,
name the unit and the time zone. Use it together with MCP for better answers,
or alone, when the assistant can run commands: it then calls the REST API
with `curl`.

For Claude Code:

```sh
mkdir -p ~/.claude/skills/kairox
curl -fsSL https://kairox-db.github.io/KairoX/skills/kairox/SKILL.md \
  -o ~/.claude/skills/kairox/SKILL.md
```

To use it without MCP, set `KAIROX_URL` (such as `http://192.168.1.50:8080`) and
`KAIROX_API_KEY` before you start the assistant.

## Turn it off

**Settings → Web and API → AI assistants (MCP)** turns `/mcp` off at once,
without a restart. In the config file:

```toml
[http]
mcp = false
```

## If it does not work

| What you see | What to do |
|---|---|
| `401` | The key is wrong, expired or revoked, or the header is missing. It must be `Authorization: Bearer kx_...` |
| `403` on connecting | The key may only write. Create one with the permission `read` |
| `403` in an answer | The key may not read that metric. Change its metrics under **Security → API keys**, or the [access rules](../../security/acl/) |
| `403`, sent by a web page | An assistant that runs in a browser page needs its address under **Settings → Security → Trusted web addresses** |
| `404` | MCP is turned off, or the server is older than this feature |
| `405` when you open `/mcp` in a browser | Normal: assistants send `POST` requests |
| `503`, KairoX Events is not installed or not running | Install the add-on: [Events](../../guides/events/#install-the-add-on) |
| `403` for an event stream | The key may not read it. Add `event:<stream>` to the key's metrics |
| No metrics | The key is limited to metrics that do not exist, or nothing was written yet |
