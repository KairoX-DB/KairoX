---
name: kairox
description: Read and explain time-series data, plant events and alarms stored in KairoX (or time-series data in KairosDB), such as sensor, machine and meter readings. Use when someone asks for current values, trends, totals, peaks or comparisons from KairoX, what happened in the plant, which alarms are open, or wants a KairoX query written.
---

# KairoX data

KairoX stores readings over time. A **metric** (`tank.level`) has one or more
**series**, told apart by **tags** (`tank=A`, `area=north`).

A reading is a number, true/false, a text (`RUNNING`) or an array of numbers,
and one metric may hold several of these. With the optional add-on KairoX
Events it also stores **events** (an operator changed a setpoint) and the steps
of **alarms** (raised, acknowledged, cleared), in named **streams**.

## Rules

1. Look names up. Metric names, tag names and tag values are exact; never guess them.
2. Let the server calculate. Ask for an average, minimum, maximum, sum or count per time slot; do not add up raw readings yourself.
3. With several series, summarise each series first, then combine them. "Total level of all tanks per hour" is the hourly average of each tank, then the sum over the tanks. Summing the raw readings of all tanks gives a number that depends on how often they report.
4. Say which time range, time zone and unit a number belongs to. Use the user's time zone, not UTC.
5. Check the time of a "current" value. A sensor that stopped still shows its last reading.
6. If an answer is marked `truncated` or `partial`, say so or ask again with longer slots.
7. Look before you explain. A note (annotation) near a jump or gap often gives the reason, and so does an event or alarm just before it. Without one, call your explanation a guess.
8. Averages, sums, minimum and maximum use only the numbers of a metric. When it also holds text, such as `ERROR`, say so; read text with `last`, `count` or the raw values. `count`, `first`, `last` and raw values give one result per data type.
9. "No open alarms" is an answer only if the request worked. If it failed, or KairoX Events is not installed, say that the alarms are unknown.
10. KairoX only keeps the record of alarms. Nobody can acknowledge one through it; that is done in the control system.

## With the KairoX MCP tools

Use these when tools named `list_metrics` and `query_metric` are available.

| Question | Tools |
|---|---|
| What data is there? | `list_metrics`, or `list_assets` for plant equipment |
| What does this metric measure, and per what? | `describe_metric` |
| What is it now? | `latest_values` |
| Trend, total, peak, comparison | `query_metric`; `group_by` for one line per tag value, `every=all` for one number |
| When exactly was the peak? | `query_metric` with `aggregator=max`, then again with a short range around it |
| Why did it jump? | `list_annotations` and `search_events` for the time just before |
| Who changed it? What happened? | `search_events` |
| Which alarms are open? | `list_open_alarms` |
| How often, how long, who acknowledged it? | `alarm_history`, with `stream` and `alarm` from the two above |
| How many events per hour or type? | `query_metric` on the metric `events`, `aggregator=sum`, `combine_series=sum`, `group_by` `type`, `source`, `severity`, `category` or `stream` |
| Rate of change, filters, running hours, several metrics | `list_aggregators`, then `run_query` |

Example: "Which tank was fullest yesterday?"

1. `list_metrics` with `search: "tank"` gives `tank.level`.
2. `describe_metric` shows the tag `tank` and the unit `%`.
3. `query_metric` with `metric: "tank.level"`, `start: "2026-12-27"`, `end: "2026-12-28"`, `time_zone: "Asia/Kolkata"`, `aggregator: "max"`, `every: "1h"`, `group_by: ["tank"]`. Each line's `max` is its highest hour.

## Without the tools: the REST API

Take the address from the environment variable `KAIROX_URL` (for example
`http://localhost:8080`) and a **read-only** API key from `KAIROX_API_KEY`. If
they are not set, ask the user for the address and to set the key themselves;
do not ask for a key or password in the chat. Leave the `Authorization` header
out if the server needs no sign-in.

```sh
# Metric names
curl -s -H "Authorization: Bearer $KAIROX_API_KEY" "$KAIROX_URL/api/v1/metricnames"

# Tags of a metric in the last 30 days
curl -s -H "Authorization: Bearer $KAIROX_API_KEY" -H 'Content-Type: application/json' \
  "$KAIROX_URL/api/v1/datapoints/query/tags" \
  -d '{"start_relative": {"value": 30, "unit": "days"}, "metrics": [{"name": "tank.level"}]}'

# Hourly average of each tank, then the total of the tanks, in each area
curl -s -H "Authorization: Bearer $KAIROX_API_KEY" -H 'Content-Type: application/json' \
  "$KAIROX_URL/api/v1/datapoints/query" -d '{
    "start_relative": {"value": 24, "unit": "hours"},
    "time_zone": "Asia/Kolkata",
    "metrics": [{
      "name": "tank.level",
      "group_by": [{"name": "tag", "tags": ["area"]}],
      "aggregators": [{"name": "avg", "sampling": {"value": 1, "unit": "hours"}, "align_sampling": true}],
      "across_series": {"aggregators": ["sum"]}
    }]
  }'

# Newest events of the last 24 hours; leave streams out for all
curl -s -H "Authorization: Bearer $KAIROX_API_KEY" -H 'Content-Type: application/json' \
  "$KAIROX_URL/api/v1/events/query" \
  -d '{"filter": {"streams": ["dcs1"], "text": "pump"}, "limit": 50}'

# Open alarms that nobody acknowledged
curl -s -H "Authorization: Bearer $KAIROX_API_KEY" -H 'Content-Type: application/json' \
  "$KAIROX_URL/api/v1/alarms/active" -d '{"filter": {"state": {"acknowledged": false}}}'

# One alarm in the last 30 days
curl -s -H "Authorization: Bearer $KAIROX_API_KEY" -H 'Content-Type: application/json' \
  "$KAIROX_URL/api/v1/alarms/history" -d '{"stream": "dcs1", "alarm": "LIC101.Low"}'
```

- Events and alarms use ISO 8601 times with an offset instead, in `from` and `to`. They answer `503` when the add-on KairoX Events is not installed.
- `GET /api/v1/type-locks` lists the metrics that accept one data type only.
- Times of readings, in requests and answers are epoch **milliseconds** (UTC). Convert them before you show them.
- Units: `milliseconds`, `seconds`, `minutes`, `hours`, `days`, `weeks`, `months`, `years`.
- `tags` filters: `"tags": {"tank": ["A", "B"]}`.
- `GET /api/v1/features` lists every aggregator with its parameters, and `GET /api/v1/openapi.json` describes the whole API.
- Errors come as `{"errors": ["..."]}` and say what to change.
- KairosDB answers the same calls, but has no `across_series`.

Only read. Writing, deleting or a `save_as` aggregator changes stored data: do
that only when the user asks for exactly that.
