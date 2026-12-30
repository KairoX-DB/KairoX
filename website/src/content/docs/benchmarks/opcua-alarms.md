---
title: "Test report: OPC UA alarms"
description: "Alarms of a simulated OPC UA server compared with what was saved, while the connector was killed, the storage went away and the server restarted."
template: splash
---

**Result: none of 166 alarm steps was missing**, and after each part the list of
open alarms was the same as the server's. We killed the connector, made the
storage unreachable and restarted the OPC UA server while alarms arrived.

| What we did | Steps to compare, run 1 and 2 | Missing | Open alarms right |
|---|--:|--:|---|
| Nothing, alarms just arrive | 27, 27 | **0** | Yes |
| Killed the connector for 8 seconds | 5, 12 | **0** | Yes |
| Storage unreachable for 10 seconds | 29, 32 | **0** | Yes |
| Restarted the OPC UA server | 17, 17 | **0** | Yes |

We also acknowledged an alarm on the OPC UA server in each run. It was saved
with who did it and the comment.

*Run on 30 December 2026 with builds before their release. The full output is in
[`tests/bench/results/2026-12-30-opcua-alarms.txt`](https://github.com/KairoX-DB/KairoX/blob/main/tests/bench/results/2026-12-30-opcua-alarms.txt).*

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
| Connector | The build of [pull request 6](https://github.com/KairoX-DB/OPCUA-Connector/pull/6) |
| Storage | The [Events add-on](../../guides/events/) with Cassandra 5.0.7, one copy. The connector sent to the add-on directly, not through KairoX |
| Storage unreachable | The test script passes requests on, and refuses them for 10 seconds |

**Limits.** The numbers are small, about 30 steps in each part. We tested one
simulated server, no alarm flood and no encrypted connection.

## Repeat it yourself

You need a Linux machine with Docker, Rust, Node.js and Python 3. It takes about
90 seconds after the build and uses a new stream name each time.

```sh
git clone https://github.com/KairoX-DB/OPCUA-Connector && cd OPCUA-Connector
(cd ui && npm ci && npm run build) && cargo build
pip install asyncua==3.0.1

docker run -d --name plc-alarms --network host \
  mcr.microsoft.com/iotedge/opc-plc --pn=50000 --aa --alm --ses --ut --wp=8099

# With storage played by the script, nothing else needed
python3 scripts/alarm-test.py

# With a running Events add-on; TOKEN is its KAIROX_EVENTS_TOKEN
python3 scripts/alarm-test.py --addon http://127.0.0.1:8094 --key TOKEN
```

**Do not point it at a real plant server:** it acknowledges an alarm there, as an
operator would, and restarts the container named `plc-alarms`.
