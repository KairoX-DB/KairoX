---
title: Set up a cluster
description: Turn single KairoX servers into one cluster from the web UI, with a one-time key. Each server's Cassandra joins the storage cluster by itself.
---

A cluster is several KairoX servers working as one. Writes are shared
between them, every server answers queries, and each server's Cassandra
joins one storage cluster, so the disk space of all servers adds up. You do
it all in the web UI with a one-time key. No config files to edit and
nothing to type on the command line.

## Before you start

- Install KairoX on every server with the install bundle (see
  [One-step install](../../install/one-step/)). Each server gets its own KairoX and its own
  Cassandra.
- The servers must reach each other. KairoX uses TCP ports 8080 (web UI
  and API) and 8091 (cluster), and UDP 8093 to find waiting servers on the
  local network. Cassandra uses TCP 7000 between servers.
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

Above the button is the **address the other servers use to reach this
one**. It is **Settings → Cluster → Cluster address for others** when that
is set; otherwise this server's address towards the seeds, or the address
you opened the page on. If the server has more than one network, check it
is the one the other servers are on, and change it if not.

It shows a **join key**. The key works for one server and for 15 minutes.
Choose **New key** for another one.

![The one-time join key](../../../assets/cluster/02-join-key.jpg)

## 2. Type the key on the new server

Sign in on the new server, open **Cluster → Join a cluster**, type the key
and choose **Wait to be added**.

![Type the key on the new server](../../../assets/cluster/03-type-the-key.jpg)

The new server now waits until the first server adds it.

![Waiting to be added](../../../assets/cluster/04-waiting.jpg)

## 3. Find the server and pick its role

Back on the first server, choose **The key is typed in: find the server**.
KairoX searches the local network and lists the server that is waiting. If
it is on another network, type its IP address or host name and choose
**Search**.

![The waiting server is found](../../../assets/cluster/05-find.jpg)

Pick what the server does:

| Role | What it does |
|---|---|
| **Full** | Stores data, takes writes and answers queries. Three Full servers give high availability. |
| **Write-only** | Takes writes from collectors and stores them. For heavy ingest. |
| **Read-only** | Answers queries and runs the web UI, kept off the write path. For dashboards and reports. |

![Pick the role](../../../assets/cluster/06-role.jpg)

## 4. Add it

Check the summary and choose **Add**. The new server gets the cluster's
name, secret, logins and API keys, so the same users and keys work
everywhere. The first time, its Cassandra restarts once so the other
Cassandras can reach it.

![Add the server](../../../assets/cluster/07-add.jpg)

The page follows the new server while it restarts, connects, takes its
share of the writes and its Cassandra copies its share of the stored data.

![Catching up](../../../assets/cluster/08-catching-up.jpg)

When every line has a tick, the server is in the cluster. Usually this
takes under a minute; copying the stored data takes longer when there is a
lot of it.

![The server is in the cluster](../../../assets/cluster/09-joined.jpg)

Repeat steps 1 to 4 for each server. **Cluster → Overview** shows all of
them and how the writes are shared.

![Three servers in the cluster](../../../assets/cluster/10-three-servers.jpg)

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

## Change or remove a server later

**Cluster → Servers** lists every server. Use **Role** to change what a
server does, or **Remove** to take it out of the cluster. A removed server
goes back to running alone. A server that is down can be removed too; if it
is started again later, it comes back by itself.
