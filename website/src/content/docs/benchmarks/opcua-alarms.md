---
title: "Test report: OPC UA alarms"
description: "None of 409 alarm steps missing while we stopped the connector, KairoX, the Events add-on, Cassandra and the OPC UA server in turn. With the script to repeat it."
template: splash
---

**Result: none of 409 alarm steps was missing**, and after each part the list of
open alarms in KairoX was the same as the server's. While alarms arrived, we
stopped every part of the chain in turn.

| What we did | Steps to compare, run 1 and 2 | Missing | Open alarms right |
|---|--:|--:|---|
| Nothing, alarms just arrive | 33, 30 | **0** | Yes |
| Killed the connector for 8 seconds | 17, 17 | **0** | Yes |
| Killed KairoX for 10 seconds | 31, 39 | **0** | Yes |
| Killed the Events add-on for 10 seconds | 31, 32 | **0** | Yes |
| Killed Cassandra for 10 seconds, plus its start | 74, 71 | **0** | Yes |
| Restarted the OPC UA server | 17, 17 | **0** | Yes |

Also checked:

- **Who acknowledged.** We acknowledged an alarm on the OPC UA server in each
  run. It was saved with the user and the comment.
- **The key.** The connector asked KairoX for access and got an API key. That
  key could write alarms of its own plant only. KairoX refused other names, and
  refused reading.
- **All other events, encrypted.** With both switched on, all 102 events and
  alarm steps that the connector received in 24 seconds were saved.

*Run on 30 December 2026 with builds before their release. The full output is in
[`tests/bench/results/2026-12-30-opcua-alarms.txt`](https://github.com/KairoX-DB/KairoX/blob/main/tests/bench/results/2026-12-30-opcua-alarms.txt),
with two more runs without KairoX in between.*

## What "missing" means

A second OPC UA client listened to the same server and wrote down every alarm
step. A step counts as missing if this client saw it while the connector was
connected and it was not saved afterwards.

**Steps that happen while the connector is off or disconnected are not
counted.** The server does not repeat them. After it reconnects, the connector
asks for all current alarms:

- One that is still open is saved in its present state.
- One that ended is saved as `lost`: it is no longer open, and nobody saw when
  it ended.
- One that came and went is never seen.

## Setup

| | |
|---|---|
| Machine | One cloud virtual machine with 4 vCPU and 16 GB RAM, everything on it |
| OPC UA server | Microsoft's simulator [opc-plc](https://github.com/Azure-Samples/iot-edge-opc-plc) with its alarms switched on, no encryption |
| Connector | [Pull request 6](https://github.com/KairoX-DB/OPCUA-Connector/pull/6) |
| KairoX | [Pull request 108](https://github.com/KairoX-DB/KairoX/pull/108), sign-in required, with the [Events add-on](../../guides/events/) and Cassandra 5.0.7, one copy of the data |
| Kill | `docker kill`, 10 seconds later `docker start`, then wait until KairoX has caught up |

**Limits.** The numbers are small, 17 to 74 steps in each part. We tested one
simulated server and no alarm flood. The programs were killed, but the machine
kept its power.

## Repeat it yourself

You need a Linux machine with Docker, Rust, Node.js and Python 3. It takes about
3 minutes after the build and uses a new stream name each time.

```sh
git clone https://github.com/KairoX-DB/OPCUA-Connector && cd OPCUA-Connector
(cd ui && npm ci && npm run build) && cargo build
pip install asyncua==3.0.1

docker run -d --name plc-alarms --network host \
  mcr.microsoft.com/iotedge/opc-plc --pn=50000 --aa --alm --ses --ut --wp=8099

# Quick, without KairoX: the script plays its part
python3 scripts/alarm-test.py

# The whole chain. The names are those of your containers in `docker ps`
export KAIROX_ADMIN_PASSWORD='your admin password'
python3 scripts/alarm-test.py --kairox http://127.0.0.1:8080 --admin \
  --stop kairox-kairox-1 --stop kairox-events --stop kairox-cassandra-1
```

KairoX needs the access mode `authenticated` and the Events add-on. It takes
at most three requests for access from one computer in 15 minutes, so you can
run the script three times in that time.

**Use a test KairoX and never a real plant server.** The script kills the
containers you name, acknowledges an alarm on the OPC UA server as an operator
would, and restarts the container `plc-alarms`.
