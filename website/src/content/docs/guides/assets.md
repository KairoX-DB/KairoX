---
title: ISA-95 asset hierarchy
description: Model your plant as a tree of equipment, link each piece of equipment to the series that measure it, and browse values by asset.
---

Tags tell you *which series* a value belongs to. An **asset model** tells
you *what it is*: the oven on line 2 in the Pune plant, and which of its
series is the temperature, the door switch and the energy meter. KairoX
keeps this model as a tree of assets following ISA-95 (and ISA-88 below the
unit), so operators and reports can find data by equipment instead of by
metric name.

Nothing needs switching on: the **Assets** section of the web UI is there
from the first start, empty until you add assets. The model is stored in
Cassandra, so every server in a cluster sees the same tree.

## The levels

ISA-95 Part 1's role-based equipment hierarchy, with the ISA-88 modules
below the work units:

| Level | Depth | What it is | Typical example |
|---|---|---|---|
| Enterprise | 0 | The company | Acme Foods |
| Site | 1 | A plant or location | Pune plant |
| Area | 2 | A part of a site with its own purpose | Bakery hall |
| Process cell | 3 | Batch production (work center), holds units | Mixing |
| Production unit | 3 | Continuous production (work center), holds units | Distillation |
| Production line | 3 | Discrete production (work center), holds work cells | Line 2 |
| Storage zone | 3 | Material storage (work center), holds storage units | Tank farm |
| Unit | 4 | Work unit of a process cell or production unit | Reactor R-101 |
| Work cell | 4 | Work unit of a production line | Oven, press |
| Storage unit | 4 | Work unit of a storage zone | Silo 3 |
| Equipment module | 5 | Equipment inside a unit (ISA-88) | Dosing system |
| Control module | 6 | The lowest level: one sensor, valve or motor (ISA-88) | Temperature sensor TT-12 |

Rules KairoX checks for you:

- A child is always **deeper** than its parent. Levels **may be skipped**:
  any level can be a root, and a work cell can sit directly under an area.
- A work unit sits under a work center **of its kind**: units under process
  cells and production units, work cells under production lines, storage
  units under storage zones.
- Names are unique among siblings, so every asset has a readable **path**
  such as `Acme Foods / Pune plant / Bakery hall / Line 2 / Oven`.
- **Assets → ISA-95 levels** in the UI lists the levels with these rules.

## Bindings: linking an asset to its data

A **binding** names a series from the asset's point of view:

| Binding | Metric | Tags | Unit |
|---|---|---|---|
| `temperature` | `line2.oven.temp` | `zone: 1` | °C |
| `door_open` | `line2.oven.door` | | |
| `energy` | `site.energy.kwh` | `meter: OV2` | kWh |

The tags choose which series of the metric: every listed tag must match.
No tags means every series of the metric. Assets also carry free
**attributes** (manufacturer, serial number, commissioning date).

### Bound series: an example

A **bound series** is the same thing seen from the data's side: a series
that has been linked to an asset.

Three machines each have an energy meter, and all meters write to one metric,
`site.energy.kwh`, with a tag that says which meter it is:

| Metric | Tag | Latest value |
|---|---|---|
| `site.energy.kwh` | `meter=OV1` | 812.5 |
| `site.energy.kwh` | `meter=OV2` | 430.0 |
| `site.energy.kwh` | `meter=PR1` | 95.2 |

The oven on line 2 is meter OV2. Nobody remembers that, so bind it once:

1. Open **Assets → Asset tree**, select **Oven** and choose the pencil.
2. Under **Bound series** choose **Add** and fill in: name `energy`, metric
   `site.energy.kwh`, tags `meter=OV2`, unit `kWh`.
3. **Save**. The oven now shows **energy 430 kWh** under *Live values*, and
   the binding is listed on **Assets → Bound series**.

What each field is for:

| Field | Means | If you leave it out |
|---|---|---|
| Name | What people call it: `energy`, `temperature` | Required |
| Metric | Where the values are | Required |
| Tags | Which series of the metric, as `tag=value`, separated by commas | Every series of the metric. The oven would show the newest value of *any* of the three meters |
| Unit | Shown after the value | No unit is shown |

Binding copies and changes nothing. Deleting an asset or a binding does not
delete data.

## Use it in the web UI

1. Open **Assets → Asset tree** and click **Add**. Start with the top of
   your plant (an enterprise or a site).
2. Select an asset and add children below it. The level list only offers
   levels allowed there.
3. On an asset, add **bindings**: pick the metric, optionally tags, a unit
   and a description. Add attributes if you want them.
4. The asset view shows the **latest value** of every binding; switch on
   *include assets below* to see a whole line or area at once. Click a value
   to open it in the Query Explorer.
5. **Assets → Bound series** lists every binding in the plant: find which
   equipment a metric belongs to, or series that are not bound yet.

## Use it through the API

All endpoints are under `/api/v1/assets` ([OpenAPI](../../api/overview/)).
Reading needs read access; creating, changing and deleting need write
access, and a binding needs read access to its metric.

```sh
# The levels and what may sit below each
curl localhost:8080/api/v1/assets/levels

# Create a site, then a line below it
curl -X POST localhost:8080/api/v1/assets -H 'Content-Type: application/json' \
  -H 'Authorization: Bearer <api key>' \
  -d '{"name": "Pune plant", "level": "site"}'
curl -X POST localhost:8080/api/v1/assets -H 'Content-Type: application/json' \
  -H 'Authorization: Bearer <api key>' \
  -d '{"name": "Line 2", "level": "production_line", "parent": "<site id>"}'

# A work cell with bindings and attributes
curl -X POST localhost:8080/api/v1/assets -H 'Content-Type: application/json' \
  -H 'Authorization: Bearer <api key>' -d '{
  "name": "Oven", "level": "work_cell", "parent": "<line id>",
  "attributes": { "vendor": "Heatco", "serial": "HC-2291" },
  "bindings": [
    { "name": "temperature", "metric": "line2.oven.temp", "tags": { "zone": "1" }, "unit": "°C" },
    { "name": "door_open", "metric": "line2.oven.door" }
  ] }'

# Latest values of the oven, or of everything under the line
curl 'localhost:8080/api/v1/assets/<oven id>/values'
curl 'localhost:8080/api/v1/assets/<line id>/values?descendants=true&lookback_secs=900'
```

| Endpoint | Does |
|---|---|
| `GET /api/v1/assets` | Every asset with its path. `?q=` searches names, paths, descriptions, attributes and metrics; `?metric=` finds the assets bound to a metric |
| `POST /api/v1/assets` | Create |
| `GET /api/v1/assets/{id}` | One asset, its path and its children |
| `PUT /api/v1/assets/{id}` | Replace: rename, move to another parent, change level, edit bindings |
| `DELETE /api/v1/assets/{id}` | Delete; `?recursive=true` deletes everything below too |
| `GET /api/v1/assets/{id}/values` | Latest value of each binding; `lookback_secs` (default 3,600, at most 31 days), `descendants=true` |

Level ids in the API: `enterprise`, `site`, `area`, `process_cell`,
`production_unit`, `production_line`, `storage_zone`, `unit`, `work_cell`,
`storage_unit`, `equipment_module`, `control_module`.

## Good to know

- Changes are recorded in the [audit log](../../security/audit/)
  (`asset.create`, `asset.update`, `asset.delete`).
- Values are only shown for metrics the caller may read
  ([metric access rules](../../security/acl/)).
- Up to 100,000 assets, 256 bindings and 64 attributes per asset.
- The tree is kept in Cassandra with the data. A
  [config backup](../../api/jobs/) does not include it yet; export it with
  `GET /api/v1/assets` if you need a copy.

## Next

- Keep less data per asset: [Deadband and swinging-door compression](../compression/)
- Report on equipment time in a state: [historian aggregates](../historian/#historian-aggregates)
