---
title: OPC UA connector
description: "Record OPC UA data from a PLC, DCS or SCADA server into KairoX: pick the variables on a web page, no code."
---

The OPC UA connector reads values from a PLC, DCS or SCADA server and stores
them in KairoX. You choose what to record on its own web page, much like in
UaExpert.

:::note
Download the connector from its
[releases](https://github.com/KairoX-DB/OPCUA-Connector/releases). It needs KairoX
1.2.0 or later to ask for its key and to record alarms.
:::

## How it fits together

| Part | Where it runs | What you do there |
|---|---|---|
| Your OPC UA server | The PLC, DCS or SCADA system | Allow the connector's certificate, if it asks |
| The connector | Any Linux server with Docker, best close to the plant | Pick variables, watch live values |
| KairoX | Its own server | Accept the connector, then query and chart |

The connector needs its own web page because it often runs in the plant
network, where KairoX does not. It opens every connection itself, so the plant
network needs no open port.

## Example: a boiler temperature

1. Install the connector and open its page, `https://<its server>:8085`.
2. Choose a **metric prefix** for the plant, such as `acme.kolkata`.
3. Under **Settings**, connect to KairoX. The connector finds KairoX on the
   network, and an administrator [accepts it](../../security/api-keys/#connectors-that-ask).
   Or paste an API key.
4. Under **Servers**, add `opc.tcp://192.168.1.20:4840` and trust its
   certificate.
5. Tick the folder `Boiler1` and press **Record**.

`Boiler1/Temperature` is now the metric `acme.kolkata.dcs1.Boiler1.Temperature`
in KairoX, with the tag `node_id` holding the OPC UA node id. Nobody types
names, also not for 10,000 variables.

## Alarms

![The connector's list of open alarms](../../../assets/connectors/opcua-alarms.jpg)

If your server reports alarms, set **Alarms and events** to **Record alarms**
under **Servers, Edit**. Every step is then saved in KairoX: raised,
acknowledged and by whom, cleared. [Alarms](../../guides/alarms/) shows how to
look at them, and the add-on that KairoX needs for this.

The connector never acknowledges an alarm. Operators do that on their usual
screen.

An alarm that comes and goes while the connector is off or disconnected is not
seen. After it reconnects, the list of open alarms is right again. The
[test report](../../benchmarks/opcua-alarms/) shows what we checked.

## Unchanged or missing?

The connector stores a value when it changes, and an unchanged one again every
10 minutes. When the connection drops it stores one value marked **bad**. So a
flat line means the value did not change, and a gap means there is no data.
KairoX charts and time-weighted averages
[stop at the bad mark](../../reference/aggregators/historian/).

Do not set a [type lock](../../guides/data-types/#lock-a-metric-to-one-type) on a
metric of this connector unless you can do without values of another type: the
connector drops a reading that KairoX refused.

## If KairoX is away

Readings and alarms wait on the connector's disk and are sent when KairoX is
back.

## How big a server

Measured with every variable changing every second:

| Variables | CPU | Memory |
|---|---|---|
| 1,000 | under 1% of one core | 70 MB |
| 10,000 | 7% of one core | 83 MB |
| 50,000 | 38% of one core | 319 MB |

To spread the load, run several connectors, for example one per plant area.

The full guide with screenshots is in the
[connector's repository](https://github.com/KairoX-DB/OPCUA-Connector).
