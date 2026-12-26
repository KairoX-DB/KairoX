---
title: Run KairoX as a systemd service
description: "Run KairoX as a hardened systemd service on Linux: unit file, user, data folder and logs."
---

The unit file is [`deploy/systemd/kairox.service`](https://github.com/KairoX-DB/KairoX/blob/main/deploy/systemd/kairox.service)
in the repository. Install and start it:

```sh
sudo curl -L -o /etc/systemd/system/kairox.service \
  https://raw.githubusercontent.com/KairoX-DB/KairoX/main/deploy/systemd/kairox.service
sudo systemctl daemon-reload
sudo systemctl enable --now kairox
journalctl -u kairox -f        # look for setup_token=... on first start
```

## What the unit does

```ini
[Service]
Type=exec
User=kairox
Group=kairox
ExecStart=/usr/bin/kairox --config /etc/kairox/kairox.toml
ExecReload=/bin/kill -HUP $MAINPID     # reloads TLS certificates
Restart=on-failure
TimeoutStopSec=60s                     # time to flush the WAL on stop
LimitNOFILE=1048576
StateDirectory=kairox                  # /var/lib/kairox
StateDirectoryMode=0750                # no access for others
ConfigurationDirectory=kairox          # /etc/kairox
```

It is hardened for least privilege (IEC 62443 and NERC CIP style):
`NoNewPrivileges`, `ProtectSystem=strict`, `ProtectHome`, `PrivateTmp`,
`PrivateDevices`, kernel and cgroup protection, a native-only syscall
architecture, `MemoryDenyWriteExecute`, an empty capability set, and write
access only to `/var/lib/kairox`. The data folder is mode 0750; KairoX also
removes access for others from it on every start, so a folder created 0755
by an older setup passes the IQ check after an upgrade.

## Everyday commands

| Task | Command |
|---|---|
| Start, stop, restart | `sudo systemctl start\|stop\|restart kairox` |
| Reload TLS certificates after renewal | `sudo systemctl reload kairox` |
| Logs | `journalctl -u kairox` |
| Log level | `sudo systemctl edit kairox` and set `Environment=RUST_LOG=debug` |

## Graceful shutdown

On `SIGTERM` KairoX stops accepting connections and flushes buffered writes
to Cassandra. Points not flushed within the stop timeout stay in the WAL and
are replayed on the next start, so nothing is lost.

## Binding to ports below 1024

The unit has no capabilities. To serve HTTPS on port 443, put a load
balancer in front, or add `AmbientCapabilities=CAP_NET_BIND_SERVICE` and
`CapabilityBoundingSet=CAP_NET_BIND_SERVICE` with `systemctl edit kairox`.
