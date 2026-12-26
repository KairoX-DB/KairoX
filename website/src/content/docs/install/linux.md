---
title: Install KairoX on Linux without Docker
description: Run the KairoX program directly on Linux under systemd, taken from a release bundle.
---

Every release ships as an install bundle per CPU type on
[GitHub Releases](https://github.com/KairoX-DB/KairoX/releases):
`kairox-<version>-linux-amd64.zip` and `kairox-<version>-linux-arm64.zip`
(each with a `.tar.gz` twin and `.sha256` checksums). The easiest way to use
one is the [one-step install](../one-step/), which runs KairoX and Cassandra
in Docker.

To run KairoX directly under systemd instead, take the program and web UI
out of the bundle's Docker image. Docker is only needed for this one step,
and can be on another machine.

## Get the program

```sh
# the latest release; or set a version by hand, e.g. VERSION=X.Y.Z
VERSION=$(curl -fsSLo /dev/null -w '%{url_effective}' https://github.com/KairoX-DB/KairoX/releases/latest | sed 's/.*v//')
ARCH=amd64                         # or arm64 (uname -m says aarch64)
BASE=https://github.com/KairoX-DB/KairoX/releases/download/v$VERSION

curl -LO $BASE/kairox-$VERSION-linux-$ARCH.zip
curl -LO $BASE/kairox-$VERSION-linux-$ARCH.zip.sha256
sha256sum -c kairox-$VERSION-linux-$ARCH.zip.sha256
unzip kairox-$VERSION-linux-$ARCH.zip
cd kairox-$VERSION-linux-$ARCH

# copy the program and the web UI out of the image
docker load -i kairox-image.tar.gz
docker create --name kx-extract kairox:$VERSION
docker cp kx-extract:/usr/bin/kairox ./kairox
docker cp kx-extract:/usr/share/kairox/ui ./ui
docker rm kx-extract
```

## Install

```sh
sudo useradd --system --home-dir /var/lib/kairox --shell /usr/sbin/nologin kairox
sudo install -m 755 kairox /usr/bin/kairox
sudo mkdir -p /usr/share/kairox && sudo cp -r ui /usr/share/kairox/ui
sudo install -D -m 640 -o root -g kairox kairox.toml /etc/kairox/kairox.toml
```

Then edit `/etc/kairox/kairox.toml` (at least the `[storage]` section; see
[Configuration](../../reference/configuration/)) and run it as a
[systemd service](../../install/systemd/).

## Check it

```sh
curl -s localhost:8080/api/v1/version
# {"version":"KairoX <version>"}
curl -si localhost:8080/api/v1/health/check | head -1
# HTTP/1.1 204 No Content
```

## Upgrade

1. Download and verify the new bundle, and take the program and UI out of it as above.
2. Replace `/usr/bin/kairox` and `/usr/share/kairox/ui`.
3. `sudo systemctl restart kairox`. On stop, KairoX flushes its WAL (up to
   60 seconds with the shipped unit); anything left is replayed on start.

Read the [CHANGELOG](https://github.com/KairoX-DB/KairoX/blob/main/CHANGELOG.md)
before upgrading.
