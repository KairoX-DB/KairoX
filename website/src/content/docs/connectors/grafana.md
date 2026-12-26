---
title: Connect Grafana to KairoX
description: Install the KairoX data source in Grafana, connect it to your server and build your first chart, step by step with pictures.
---

[Grafana](https://grafana.com/oss/grafana/) draws dashboards from many kinds of
databases. The **KairoX data source** is a plugin that teaches it to read
KairoX. This page goes from nothing to a chart in four steps.

:::note[Not in the Grafana catalog yet]
Grafana calls the plugin **unsigned** until it is listed in the Grafana
catalog, and it does not load unsigned plugins unless you allow them by name.
Step 1 includes that setting. Grafana Cloud cannot load unsigned plugins, so
for now you need a Grafana that you run yourself.
:::

## Before you start

- **Grafana 11.0 or later**, run by you, with admin access to it.
- **A KairoX server** that the *Grafana server* can reach, on port 8080 unless
  you changed it. Your browser never talks to KairoX directly.
- **A read-only API key**, if your KairoX asks for a login. In the KairoX web
  UI, open **Security → API keys** and create one with the permission `read`
  ([more](../../security/api-keys/)). An open KairoX needs no key.

No data yet? [Load the sample data](#sample-data-and-dashboard) to follow
along with the same boiler as in the pictures.

## Step 1: Install the plugin

Choose the way you run Grafana.

### Docker Compose

Needs Grafana 11.5 or later. Save this as `docker-compose.yml`:

```yaml
services:
  grafana:
    image: grafana/grafana:latest
    restart: unless-stopped
    ports:
      - "3000:3000"
    environment:
      GF_SECURITY_ADMIN_PASSWORD: ${GF_ADMIN_PASSWORD}
      # Download the KairoX plugin when Grafana starts
      GF_PLUGINS_PREINSTALL_SYNC: kairox-datasource@@https://github.com/KairoX-DB/kairox-grafana-connector/releases/latest/download/kairox-datasource.zip
      # Allow this one unsigned plugin
      GF_PLUGINS_ALLOW_LOADING_UNSIGNED_PLUGINS: kairox-datasource
    volumes:
      - grafana-data:/var/lib/grafana
volumes:
  grafana-data:
```

Put the password you want in a file named `.env` beside it, then start Grafana:

```sh
echo 'GF_ADMIN_PASSWORD=choose-a-password' > .env
docker compose up -d
```

### Linux package

1. Install the plugin:

   ```sh
   sudo grafana cli \
     --pluginUrl https://github.com/KairoX-DB/kairox-grafana-connector/releases/latest/download/kairox-datasource.zip \
     plugins install kairox-datasource
   ```

2. Allow it in `/etc/grafana/grafana.ini`:

   ```ini
   [plugins]
   allow_loading_unsigned_plugins = kairox-datasource
   ```

3. Restart Grafana:

   ```sh
   sudo systemctl restart grafana-server
   ```

### Windows, macOS, Kubernetes or no internet

The connector's
[install guide](https://github.com/KairoX-DB/kairox-grafana-connector/blob/main/docs/INSTALL.md)
covers these, and upgrades.

### Check that it is there

Open Grafana on port 3000 and sign in as `admin`. Go to **Administration →
Plugins and data → Plugins** and search for `kairox`. It shows as
**Installed**. The red **Unsigned** label is expected for now.

![The Grafana plugin list with KairoX, marked Unsigned and Installed.](../../../assets/connectors/grafana/01-plugin-installed.jpg)

## Step 2: Connect it to KairoX

1. Go to **Connections → Data sources** and choose **Add new data source**.
2. Search for `KairoX` and select it.

   ![The Add data source page with KairoX found.](../../../assets/connectors/grafana/02-add-data-source.jpg)

3. Fill in the settings:

   - **URL**: the address of KairoX as the Grafana server sees it, such as
     `http://kairox.example.com:8080`. Leave out `/api/v1`.
   - **Authentication**: **API key**, or **None** for an open KairoX.
   - **API key**: the read-only key. It starts with `kx_`.
   - **Default time zone**: yours, such as `Asia/Kolkata`. Alerts use it;
     dashboards use their own.

4. Choose **Save & test**. A green message shows the KairoX version and how
   many metrics Grafana can read.

![The data source settings, with the green message: Connected to KairoX, 5 metrics are accessible.](../../../assets/connectors/grafana/03-connected.jpg)

:::caution[Grafana in Docker]
Don't enter `localhost` as the URL. Inside a container that means the
container itself, not your server. Use the server's name or IP address.
:::

## Step 3: Draw your first chart

The example: two boilers, `b1` and `b2`, write their temperature to
`plant.boiler.temperature` every 30 seconds. We want one smooth line per boiler.

Open **Explore**, choose the KairoX data source and fill in:

| Field | Enter | Why |
|---|---|---|
| **Metric** | `plant.boiler.temperature` | What to show |
| **Group by** | `unit` | One line per boiler. Without it, both boilers are mixed into one line |
| **Tags** | `site` = `north` | Only the boilers of this site |
| **Aggregators** | **Average**, sampling **5 min**, **Align start** on | One value per 5 minutes, not ten readings, stamped with the start of those 5 minutes |
| **Alias** | `Boiler {{unit}}` | Names the lines "Boiler b1" and "Boiler b2" |

Choose **Run query**, the blue button at the top right.

![Explore in Grafana with the query filled in and one line for each of the two boilers.](../../../assets/connectors/grafana/04-explore.jpg)

The aggregators are the same as in KairoX; the
[reference](../../reference/aggregators/) explains each one.

### Total, highest or lowest of many series

:::note[Coming in the next releases]
This needs connector 1.2.0 or later **and** a KairoX release later than 1.0.4.
With older versions the field **Across series** is missing or does not work.
:::

Suppose three tanks write to `tank.level` and you want their **total** each
hour. Add **Average** with a sampling of 1 hour, leave **Group by** empty, and
choose *Sum* in **Across series**. KairoX first averages each tank on its own,
then adds up the three averages. Choose *Maximum* and *Minimum* too, and you
also get the fullest and the emptiest tank:

![Explore with Across series set to sum, maximum and minimum, and one line for each.](../../../assets/connectors/grafana/06-across-series.jpg)

The alias `{{across_series}}` names the lines *sum*, *max* and *min*.
[Per series and across series](../../guides/across-series/) explains the idea
with diagrams.

## Step 4: Build a dashboard

Go to **Dashboards → New**, add a panel and choose the KairoX data source. The
query form is the one from step 3. This is the sample dashboard:

![The sample dashboard: CPU, memory, boiler temperature and pump state panels.](../../../assets/connectors/grafana/05-dashboard.jpg)

Three common panels:

| You want | Do this |
|---|---|
| **One number**, such as today's average | Use a *Stat* panel, and set the sampling longer than the time range: 2 days for a dashboard that shows 1 day |
| **One bar per day** | Set the sampling to 1 day, turn on **Align start**, and start the time range at midnight |
| **A ranking**, such as the hottest boilers | Group by `unit`, then add the Grafana transformations **Reduce** (series to rows) and **Sort by** |

## Sample data and dashboard

The connector's repository has a script that writes six hours of sample data
for boilers, pumps and servers. It needs [Node.js](https://nodejs.org/):

```sh
git clone https://github.com/KairoX-DB/kairox-grafana-connector
cd kairox-grafana-connector
KAIROX_URL=http://kairox.example.com:8080 node examples/seed-kairox.mjs
```

If KairoX asks for a login, also set `KAIROX_API_KEY` to a key that may
**write**. The script adds metrics named `plant.*` to that server, so use a
test server if you don't want them among your own.

The sample dashboard is
[`kairox-overview.json`](https://github.com/KairoX-DB/kairox-grafana-connector/blob/main/provisioning/dashboards/kairox-overview.json).
It looks for a data source with the UID `kairox`, which you get by creating the
data source from a file, as below. Then import it with **Dashboards → New →
Import**.

## Set up the data source from a file

Instead of step 2, Grafana can create the data source when it starts. That is
handy when you set up several servers. Save this as
`/etc/grafana/provisioning/datasources/kairox.yaml` and restart Grafana:

```yaml
apiVersion: 1
datasources:
  - name: KairoX
    type: kairox-datasource
    uid: kairox
    access: proxy
    url: http://kairox.example.com:8080
    jsonData:
      authType: apiKey # or none
      defaultTimeZone: Asia/Kolkata
    secureJsonData:
      apiKey: $KAIROX_API_KEY # an environment variable of Grafana
```

## If something goes wrong

| What you see | What to do |
|---|---|
| KairoX is not in the plugin list | Check the *allow unsigned* setting from step 1, restart Grafana, and look for `kairox` in the Grafana log |
| `connection refused` | The URL or port is wrong, or KairoX is not running. On the Grafana server, try `curl -i http://kairox.example.com:8080/api/v1/health/check`; a healthy KairoX answers 204 |
| `HTTP 401` | The API key is wrong or expired. A wrong key is refused even by an open KairoX, so choose **None** if you don't need one |
| `HTTP 403` | The key works but may not read this metric. Check its permission and metric patterns |
| `percentile must be greater than 0 and at most 1` | Enter 0.95 for the 95th percentile, not 95 |
| An empty panel without an error | Check the metric name, the tag values and the time range. A name that doesn't exist gives no data, not an error |

Found a problem with the connector? Report it in
[its repository](https://github.com/KairoX-DB/kairox-grafana-connector/issues).
