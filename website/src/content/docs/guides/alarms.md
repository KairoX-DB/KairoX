---
title: Alarms
description: Keep a record of every alarm step from any control system, see which alarms are open now, and look up how long each one lasted and who acknowledged it.
---

An alarm is not one event but a small story: it is **raised**, somebody
**acknowledges** it, and it **clears**. KairoX keeps every step, and works out
from them what is still open.

KairoX never raises or acknowledges an alarm in the plant. The control system
does that, also when KairoX or the network is down. A connector, or any other
program, reports each step to KairoX.

:::note[Coming in the next release]
Alarms need the next KairoX release and the first release of the add-on.
:::

![The Alarms page: open alarms with their state, severity, message, time and reading.](../../../assets/alarms/open.jpg)

The pictures on this page show example data.

## Turn it on

Alarms are part of the optional add-on **KairoX Events**. Install it under
**Events**, **Add-on**, as the [events guide](../events/#install-the-add-on)
shows. If you have it already, select **Update or apply** there.

## The Alarms page

Open **Events**, then **Alarms**. An alarm is on the list while it is active,
or while nobody has acknowledged it. The list updates every 5 seconds.

| State | Meaning |
|---|---|
| Active, not acknowledged | Nobody has answered it yet |
| Active | Acknowledged, or its sender doesn't report that |
| Cleared, not acknowledged | It ended by itself, and still waits for somebody to see it |

Alarms that somebody set aside in the control system (shelved, suppressed or
out of service) are hidden until you turn on **Also those set aside**.

### One alarm

Click an alarm to see each time it was active in the last 30 days, how long,
who acknowledged it and after how long. Below that is every step.

![The history of the alarm LIC101.Low: three occurrences and their steps.](../../../assets/alarms/history.jpg)

## Send alarms

Any program can send alarms. It needs an API key with write access to
`event:<stream>`, the same as [for events](../events/#the-api-key).

### Raise

```sh
curl -X POST http://localhost:8080/api/v1/alarms \
  -H "Authorization: Bearer $KAIROX_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{
    "stream": "dcs1",
    "alarms": [{
      "alarm": "LIC101.Low",
      "time": "2026-12-30T08:30:00Z",
      "action": "raised",
      "source": "Area1.Boiler01.LIC101",
      "type": "LowAlarm",
      "severity": 800,
      "message": "Drum level low",
      "value": 36.8, "limit": 40, "unit": "%"
    }]
  }'
```

`alarm` is your own name for it. Use **the same name in every step**: that is
how KairoX knows they belong together.

### Acknowledge and clear

Later steps carry only what is new. Send them to the same address:

```json
{
  "stream": "dcs1",
  "alarms": [
    { "alarm": "LIC101.Low", "time": "2026-12-30T08:31:35Z",
      "action": "acknowledged", "user": "asha", "station": "OS1",
      "comment": "Pump P7 restarted" },
    { "alarm": "LIC101.Low", "time": "2026-12-30T08:45:00Z",
      "action": "cleared" }
  ]
}
```

This saves the record. It does not acknowledge anything in the control system.

### All actions

| Action | When |
|---|---|
| `raised`, `cleared` | The condition starts or ends |
| `acknowledged`, `confirmed` | Somebody saw it; somebody confirmed that it is dealt with |
| `shelved`, `unshelved` | An operator silences it for a while |
| `suppressed`, `unsuppressed` | A rule hides it, for example while the unit is stopped |
| `out_of_service`, `in_service` | It is taken out for repair |
| `enabled`, `disabled` | It is switched on or off |
| `changed` | Another severity, message or value |
| `commented` | Somebody added a remark |
| `lost` | You no longer see the alarm and don't know when it ended |

- **No acknowledgement in your system?** Send `"needs_ack": false` with
  `raised`. The alarm then closes when it clears.
- **Your source reports states, not actions?** Send `state` instead, for
  example `"state": { "active": true, "acknowledged": false }`. Leave out
  what you don't know.
- **Anything else** goes into `attributes`, as names and values.

### Answers

The answers are those of [events](../events/#the-request): 200 and 202 mean
saved, 400 means that nothing was saved, and after 503 you send the same steps
again. Sending a step twice does no harm, and steps may arrive in the wrong
order: the newest time wins.

## Ask from a program

| Address | Answer |
|---|---|
| `POST /api/v1/alarms/active` | The open alarms |
| `POST /api/v1/alarms/history` | One alarm: each time it was active, how long, who, and all steps |
| `POST /api/v1/alarms/query` | All steps between two times, with the filters of events |

Every alarm that is open, at severity 500 or more, and not acknowledged:

```sh
curl -X POST http://localhost:8080/api/v1/alarms/active \
  -H "Authorization: Bearer $KAIROX_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{"filter": {"severity_min": 500, "state": {"acknowledged": false}}}'
```

The history of one alarm in December:

```sh
curl -X POST http://localhost:8080/api/v1/alarms/history \
  -H "Authorization: Bearer $KAIROX_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{"stream": "dcs1", "alarm": "LIC101.Low",
       "from": "2026-12-01T00:00:00Z", "to": "2027-01-01T00:00:00Z"}'
```

```json
{
  "occurrences": [{
    "raised": "2026-12-30T08:30:00.000000Z",
    "acknowledged": "2026-12-30T08:31:35.000000Z",
    "acknowledged_by": "asha",
    "cleared": "2026-12-30T08:45:00.000000Z",
    "seconds_to_acknowledge": 95.0,
    "seconds_active": 900.0
  }]
}
```

The answer is shortened here. Every field is in the
[add-on's API page](https://github.com/KairoX-DB/Kairox-Events/blob/main/docs/api.md#alarms-post-alarms);
in KairoX, put `/api/v1` before each address.

## Good to know

- Each step is also an **event** with the category `alarm`. It is on the
  Events page, on your charts, and a point of the metric `events` with the tag
  `action`.
- Access rules, how long steps are kept, and what happens when something fails
  are the same as for [events](../events/#who-may-see-events).
- When a stream keeps its events for a limited time, the old steps go. An
  alarm that is still open stays on the list.
- `raised` a second time without `cleared` in between is the same occurrence.
