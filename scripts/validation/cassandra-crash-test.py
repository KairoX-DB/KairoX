#!/usr/bin/env python3
"""Kill Cassandra while readings are pushed to a running KairoX, then count what is missing.
cassandra-crash-test.py <kairox host:port> <cassandra container> <kills> <label>"""
import http.client, json, subprocess, sys, threading, time
ADDR, BOX, KILLS, LABEL = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4]


def call(m, path, b=None):
    c = http.client.HTTPConnection(ADDR, timeout=60)
    c.request(m, path, json.dumps(b) if b is not None else None, {"Content-Type": "application/json"})
    r = c.getresponse()
    t = r.read()
    partial = r.getheader("X-KairoX-Partial")
    return r.status, (json.loads(t) if t[:1] in b"{[" and t else t), partial


def metric(key):
    for line in call("GET", "/metrics")[1].decode().splitlines():
        if line.startswith(key + " "):
            return float(line.split()[1])


def docker(*a):
    return subprocess.run(["docker", *a], capture_output=True, text=True).stdout


def up():
    for _ in range(300):
        s = [l for l in docker("exec", BOX, "nodetool", "status").splitlines() if l[:2] in ("UN", "DN", "UJ", "UL", "DL")]
        if s and all(l.startswith("UN") for l in s) and metric("kairox_wal_backlog_records") == 0:
            return
        time.sleep(1)
    sys.exit("Cassandra or KairoX did not come back")


rounds = []
for k in range(KILLS):
    up()
    m, t0, sent, dead, lock = f"losstest.{LABEL}.{k + 1}", int(time.time() * 1000), [], threading.Event(), threading.Lock()

    def push(w):
        i = w
        while not dead.is_set():
            code, body, _ = call("POST", "/api/v1/datapoints", [{"name": m, "timestamp": t0 + i, "value": i, "tags": {"sensor": str(i % 64)}}])
            if code not in (200, 204):
                sys.exit(f"write refused: {code} {body}")
            with lock:
                sent.append(t0 + i)
            i += 8
    ts = [threading.Thread(target=push, args=(w,)) for w in range(8)]
    [t.start() for t in ts]
    time.sleep(6 + k * 0.037)
    docker("kill", BOX)
    dead.set()
    [t.join() for t in ts]
    time.sleep(3)
    docker("start", BOX)
    up()
    rounds.append((m, t0, sent))
    print(f"kill {k + 1}: {len(sent)} answered as saved, Cassandra is back", flush=True)
    time.sleep(30)  # KairoX has seen the restart and dropped its own copies
total = 0
for k, (m, t0, sent) in enumerate(rounds):
    for _ in range(30):
        code, r, partial = call("POST", "/api/v1/datapoints/query", {"start_absolute": t0 - 60000, "metrics": [{"name": m, "tags": {}}]})
        if code == 200 and not partial:
            break
        time.sleep(2)
    else:
        sys.exit(f"query failed: {code} {r}")
    got = {v[0] for q in r["queries"] for x in q["results"] for v in x["values"]}
    gone = [t for t in sent if t not in got]
    total += len(gone)
    print(json.dumps({"label": LABEL, "kill": k + 1, "answered_as_saved": len(sent), "missing": len(gone)}), flush=True)
print(json.dumps({"label": LABEL, "missing_total": total, "rewritten_records": metric("kairox_wal_rewritten_records_total")}))
