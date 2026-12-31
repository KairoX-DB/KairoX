---
title: KairoX connectors
description: "Connectors link KairoX to other tools: Grafana and OPC UA, with MQTT, Modbus and OpenTelemetry planned."
---

A **connector** links KairoX to another tool, so you don't have to write code
against the API. For example, the Grafana connector lets you draw a boiler's
temperature on a Grafana dashboard straight from KairoX.

Each connector has its own repository and its own releases. You install only
the ones you need, and KairoX itself does not change.

| Connector | What it does | Status |
|---|---|---|
| [Grafana](./grafana/) | Charts, dashboards and alerts in Grafana from KairoX data | <span class="kx-ok">Available</span>, not yet in the Grafana catalog |
| [OPC UA](./opc-ua/) | Records values from PLCs, DCS and SCADA systems | <span class="kx-ok">Available</span> |
| MQTT and Sparkplug B | Collects values that devices publish to an MQTT broker | <span class="kx-plan">Planned</span> |
| OTLP metrics | Receives metrics from OpenTelemetry | <span class="kx-plan">Planned</span> |
| Modbus TCP | Reads registers from meters and PLCs | <span class="kx-plan">Planned</span> |

The [roadmap](../project/roadmap/#connectors) has the full list.

## Tools that need no connector

**AI assistants** such as Claude read KairoX through the MCP server that is
built in. See [Connect an AI assistant](./ai-assistants/).

KairoX answers the same REST API as KairosDB 1.3, so a tool or script written
for KairosDB can usually point at KairoX as it is. See
[Coming from KairosDB](../docs/kairosdb-compatibility/).
