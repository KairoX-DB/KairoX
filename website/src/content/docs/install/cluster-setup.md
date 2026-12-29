---
title: Set up a KairoX cluster in the web UI
description: Turn single KairoX servers into one cluster from the web UI, with a one-time key. Each server's Cassandra joins the storage cluster by itself.
---

A cluster is several KairoX servers working as one. Writes are shared
between them, every server answers queries, and each server's Cassandra
joins one storage cluster, so the disk space of all servers adds up. You do
it all in the web UI with a one-time key. No config files to edit and
nothing to type on the command line.

Watch it done in 3 steps (2 minutes), then follow the details below:

<div class="kx-video">
  <iframe src="https://www.youtube-nocookie.com/embed/8AYnjXaDV0s" title="Video: a KairoX cluster in 3 steps" loading="lazy" referrerpolicy="strict-origin-when-cross-origin" allow="encrypted-media; picture-in-picture; fullscreen" allowfullscreen></iframe>
</div>

## Before you start

- Install KairoX on every server with the install bundle (see
  [One-step install](../../install/one-step/)). Each server gets its own KairoX and its own
  Cassandra.
- The servers must reach each other. KairoX uses TCP ports 8080 (web UI
  and API) and 8091 (cluster), and UDP 8093 to find clusters and waiting servers
  on the local network. Any computer that reaches these ports can see a
  cluster's name and its servers' names and addresses. Cassandra uses TCP 7000 between servers.
- The clocks must agree within a second. Use NTP. The **Sync** page shows
  the difference.
- Add servers **one at a time**. Wait until one is done before adding the
  next.

The server you start from keeps its data. A server that joins starts
empty and copies its share from the others. Whatever it stored while it ran
alone is kept on its disk, set aside, but it is not part of the cluster.

## 1. Start a cluster on the first server

Sign in on the first server and open **Cluster → Add a server**. Choose
**Start a cluster here**.

![Start a cluster here, or join one](../../../assets/cluster/01-start-a-cluster.jpg)

Type a **cluster name**, such as the plant or project. A new server lists
the clusters on the network by name, so give each cluster its own.

Below it is the **address the other servers use to reach this one**. It is
**Settings → Cluster → Cluster address for others** when that is set;
otherwise this server's address towards the seeds, or the address you
opened the page on. If the server has more than one network, check it is
the one the other servers are on, and change it if not.

The server restarts, which takes a few seconds, and shows a **join key**.
You stay signed in. The key works for one server and for 15 minutes.
Choose **New key** for another one.

![The one-time join key](../../../assets/cluster/02-join-key.jpg)

## 2. Choose the cluster on the new server

Sign in on the new server and open **Cluster → Join a cluster**. It lists
every cluster on the local network, with its name and servers. Choose
**Join** next to yours.

![The clusters on the network](../../../assets/cluster/03-choose-cluster.jpg)

Clusters with the same name are listed separately; tell them apart by
their servers. If your cluster is on another network, type the IP address
or host name of one of its servers and choose **Search**.

## 3. Type the key and join

Type the join key of that cluster and pick what the new server does:

| Role | What it does |
|---|---|
| **Full** | Stores data, takes writes and answers queries. Three Full servers give high availability. |
| **Write-only** | Takes writes from collectors and stores them. For heavy ingest. |
| **Read-only** | Answers queries and runs the web UI, kept off the write path. For dashboards and reports. |

![Type the key and pick the role](../../../assets/cluster/04-key-and-role.jpg)

Choose **Join**. The new server gets the cluster's name, secret, logins and
API keys, so the same users and keys work everywhere. The first time, the
first server's Cassandra restarts once so the other Cassandras can reach
it. Then the new server restarts into the cluster. You are signed out
of it: sign in again with the **same username and password you use on the
first server**. There is no separate cluster password. The users and
passwords the new server had on its own no longer work.

The first server says when the new one has joined. **Cluster → Sync** and
**Cluster → Storage** show it catching up; copying the stored data takes
longer when there is a lot of it.

![The server has joined](../../../assets/cluster/05-joined.jpg)

Repeat this with a new key for each server. **Cluster → Overview** shows
all of them and how the writes are shared.

![Three servers in the cluster](../../../assets/cluster/10-three-servers.jpg)

## 4. If the new server cannot reach the cluster

When the cluster cannot be asked from the new server (for example it uses
HTTPS or runs an older KairoX), the new server shows **Waiting to be
added**. For a cluster that is not listed at all, choose **I have a key,
but the cluster cannot be found from here** and type the key.

Then finish on the server that shows the key: choose **The new server says
"Waiting to be added": find it**, pick the server and its role, and choose
**Add**.

![The waiting server is found](../../../assets/cluster/05-find.jpg)

## 5. Choose how many copies to keep

At first every point is stored once. With three or more servers, keep 3
copies, so one server can fail and everything keeps working. Open
**Cluster → Storage**. A warning says when the number of copies is too low.

![Storage with one copy](../../../assets/cluster/11-storage-before.jpg)

Choose **Change** under **Copies of every point** and pick the number:

| Copies | Disk space you can use | When a server fails |
|---|---|---|
| 1 | All of it | Its part of the data is gone |
| 2 | Half | No data is lost; writes wait until it is back |
| 3 | A third | Everything keeps working |

![Choose the number of copies](../../../assets/cluster/12-choose-copies.jpg)

![The number of copies is set](../../../assets/cluster/13-copies-set.jpg)

Every server then copies the existing data to match, in the background.
The Storage page shows the progress until it is done.

![Copying in the background](../../../assets/cluster/14-copying.jpg)

## 6. One address for all servers (optional)

The cluster needs no load balancer to work. Send data and queries to any
server: a write goes on to the server that owns the series, and every
server answers queries for all the data.

A load balancer such as nginx or HAProxy gives collectors, Grafana and
people **one address** that keeps working when a server stops. Without
one, a client that knows only one server's address stops when that server
does. If your collectors can take a list of addresses, give them all the
servers instead.

An nginx example, with three servers:

```nginx
upstream kairox {
    ip_hash;                      # a browser stays on one server
    server 10.0.0.11:8080 max_fails=2 fail_timeout=10s;
    server 10.0.0.12:8080 max_fails=2 fail_timeout=10s;
    server 10.0.0.13:8080 max_fails=2 fail_timeout=10s;
}

server {
    listen 80;
    client_max_body_size 64m;     # large write batches

    location / {
        proxy_pass http://kairox;
        proxy_set_header Host $http_host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_connect_timeout 2s;
        proxy_read_timeout 300s;  # long queries
    }
}
```

- **Keep a browser on one server** (`ip_hash`). Each server keeps its own
  sign-ins, so a browser that moves to another server must sign in again.
  API keys work on every server.
- **Pass the Host header.** The web UI refuses changes when it does not
  match the address in the browser.
- A load balancer that checks servers itself can use
  `GET /api/v1/health/check`: 204 when healthy, 503 when not. It needs no
  sign-in.
- One load balancer is itself a single point of failure. Run two with a
  shared address (keepalived) if that matters.
- To start or join a cluster, open each server at its own address.

## Change or remove a server later

**Cluster → Servers** lists every server. Use **Role** to change what a
server does, or **Remove** to take it out of the cluster. A removed server
goes back to running alone. A server that is down can be removed too; if it
is started again later, it comes back by itself.
