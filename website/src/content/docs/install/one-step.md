---
title: One-step install on Linux
description: Install KairoX and Cassandra on one Linux server with a single script.
---

The easiest way to run KairoX. Every release has a zip per CPU type on
[GitHub Releases](https://github.com/KairoX-DB/KairoX/releases):

| File | For |
|---|---|
| `kairox-<version>-linux-amd64.zip` | 64-bit Intel and AMD servers |
| `kairox-<version>-linux-arm64.zip` | 64-bit ARM servers (Graviton, Ampere, Raspberry Pi 4/5 with a 64-bit OS) |

Each has a `.tar.gz` twin and `.sha256` checksums. The zip holds the KairoX
Docker image, a Compose file and the installer.

Watch the whole install (2 minutes), or follow the steps below:

<div class="kx-video">
  <iframe src="https://www.youtube-nocookie.com/embed/f5PdeoFZbV8" title="Video: install KairoX in 3 commands" loading="lazy" referrerpolicy="strict-origin-when-cross-origin" allow="encrypted-media; picture-in-picture; fullscreen" allowfullscreen></iframe>
</div>

## Step by step

1. **Download** the zip for your server's CPU (check with `uname -m`:
   `x86_64` is amd64, `aarch64` is arm64) and its checksum:

   ```sh
   # the latest release; or set a version by hand, e.g. VERSION=X.Y.Z
   VERSION=$(curl -fsSLo /dev/null -w '%{url_effective}' https://github.com/KairoX-DB/KairoX/releases/latest | sed 's/.*v//')
   BASE=https://github.com/KairoX-DB/KairoX/releases/download/v$VERSION
   curl -LO $BASE/kairox-$VERSION-linux-amd64.zip
   curl -LO $BASE/kairox-$VERSION-linux-amd64.zip.sha256
   sha256sum -c kairox-$VERSION-linux-amd64.zip.sha256
   ```

   Download the zip from the release's *Assets*, not *Source code*: the
   source archives cannot be installed.
2. **Copy** it to the server if you downloaded it elsewhere:
   `scp kairox-*-linux-amd64.zip user@server:`
3. **Install**: unzip it and run `sudo ./install.sh` (below). Answer the
   questions for the data folder, port, login and Beast mode; Enter keeps a default.
4. **Check**: the installer prints the web address, admin password and API
   key. Open the address in a browser and sign in as `admin`, or run:

   ```sh
   kairoxctl status                               # both containers healthy
   curl -s http://localhost:8080/api/v1/health/check   # answers 204
   ```

## Install

```sh
unzip kairox-*-linux-amd64.zip
cd kairox-*-linux-amd64
sudo ./install.sh
```

On a first install it asks four questions; press Enter to keep a default:

- the **data folder** (default `/var/lib/kairox`; put it on your largest disk),
- the **port** for the web UI and API (default 8080),
- whether every data request needs a **login or API key** (default no, like KairosDB),
- whether to turn on [**Beast mode**](../../guides/beast-mode/) (default no). It lets charts over
  years of history use every CPU core. You can change it later in **Settings → Performance**.

It shows the answers and installs only after you confirm. Options given on
the command line are not asked again; `--yes` asks nothing (for scripts).

The installer then:

1. checks memory, disk and that the port is free,
2. installs Docker and Docker Compose if they are missing (from get.docker.com),
3. loads the KairoX image and downloads Cassandra 5.0 (5.0.7 or newer),
4. puts the program in `/opt/kairox`, settings in `/etc/kairox` and data in the data folder,
5. starts both containers and waits until they report healthy,
6. sets a generated admin password and creates a read-write API key,
7. prints the web address, admin login, API key and where everything lives.

The admin password and API key are saved in `/etc/kairox/credentials.txt`,
readable by root only. Show them again with `kairoxctl info`.
If that password no longer works, see
[Lost admin password](../../security/lost-password/).

| Option | Meaning |
|---|---|
| `--port 8081` | Serve the web UI and API on another port (default 8080). |
| `--secure` | Every data request needs a login or the API key. The default is open access, like KairosDB. |
| `--beast-mode` | Turn on Beast mode. Default off. |
| `--data /mnt/disk/kairox` | Keep the data on another disk. |
| `--yes` | Ask nothing; use the options given and the defaults. |
| `--cassandra-image cassandra:5.0.7` | Pin the Cassandra image (default `cassandra:5.0`). |

Cassandra listens only on a private Docker network, so only the KairoX port
is reachable from outside. With the `ufw` firewall on, open the port with
`sudo ufw allow 8080/tcp`.

## Daily history compression

A new installation compresses stored history once a day, so it needs less disk
and charts over long ranges load faster. No value changes. The **Overview**
page shows **Daily compression on**. To turn it off, open
**Jobs → Compress history** and click the switch
([more](../../api/jobs/#compress-new-history-every-day)).

## Manage

```sh
kairoxctl status        # containers and health
kairoxctl logs          # follow the KairoX log (kairoxctl logs cassandra for Cassandra)
kairoxctl restart       # after editing /etc/kairox/kairox.toml or /opt/kairox/.env
kairoxctl info          # address, credentials, file locations
```

## Upgrade

Unzip the new release and run its `install.sh`. It keeps the data, settings,
port and passwords. If the new version's default settings differ from
yours, it leaves your `kairox.toml` alone and puts the new default next to
it as `kairox.toml.new`.

An upgrade does not turn on [daily history compression](#daily-history-compression):
the Overview then shows **Daily compression off**, and you decide.

## Remove

```sh
kairoxctl uninstall           # removes KairoX, keeps the data and settings
kairoxctl uninstall --purge   # also deletes all data and settings
```

## Requirements

64-bit Linux with 2 GB of memory or more (4 GB or more for real use), 2 GB
of free disk, and internet access during the install. Cassandra's memory is
set to a quarter of the server's memory, between 512 MB and 8 GB.
