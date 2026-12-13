---
title: One-step install
description: Install KairoX and Cassandra on one Linux server with a single script.
---

The easiest way to run KairoX. Every release has a zip per CPU type on
[GitHub Releases](https://github.com/bisudw/KairoX/releases):

| File | For |
|---|---|
| `kairox-<version>-linux-amd64.zip` | 64-bit Intel and AMD servers |
| `kairox-<version>-linux-arm64.zip` | 64-bit ARM servers (Graviton, Ampere, Raspberry Pi 4/5 with a 64-bit OS) |

Each has a `.tar.gz` twin and `.sha256` checksums. The zip holds the KairoX
Docker image, a Compose file and the installer.

## Install

```sh
unzip kairox-*-linux-amd64.zip
cd kairox-*-linux-amd64
sudo ./install.sh
```

The installer:

1. checks memory, disk and that the port is free,
2. installs Docker and Docker Compose if they are missing (from get.docker.com),
3. loads the KairoX image and downloads Cassandra 5.0 (5.0.7 or newer),
4. puts the program in `/opt/kairox`, settings in `/etc/kairox` and data in `/var/lib/kairox`,
5. starts both containers and waits until they report healthy,
6. sets a generated admin password and creates a read-write API key,
7. prints the web address, admin login, API key and where everything lives.

The admin password and API key are saved in `/etc/kairox/credentials.txt`,
readable by root only. Show them again with `kairoxctl info`.

| Option | Meaning |
|---|---|
| `--port 8081` | Serve the web UI and API on another port (default 8080). |
| `--secure` | Every data request needs a login or the API key. The default is open access, like KairosDB. |
| `--data /mnt/disk/kairox` | Keep the data on another disk. |
| `--cassandra-image cassandra:5.0.7` | Pin the Cassandra image (default `cassandra:5.0`). |

Cassandra listens only on a private Docker network, so only the KairoX port
is reachable from outside. With the `ufw` firewall on, open the port with
`sudo ufw allow 8080/tcp`.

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

## Remove

```sh
kairoxctl uninstall           # removes KairoX, keeps the data and settings
kairoxctl uninstall --purge   # also deletes all data and settings
```

## Requirements

64-bit Linux with 2 GB of memory or more (4 GB or more for real use), 2 GB
of free disk, and internet access during the install. Cassandra's memory is
set to a quarter of the server's memory, between 512 MB and 8 GB.
