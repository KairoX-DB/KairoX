#!/usr/bin/env python3
"""Send the same readings again and again with newer values while Cassandra is
down. Afterwards every reading must have the newest value.

Part of the "everything together" report on the website:
https://kairox-db.github.io/KairoX/benchmarks/everything-together/

Python 3.9+, standard library only. Use a test installation: it kills
Cassandra. It leaves one metric newest.* behind.

  python3 newest_value.py --password PW \\
      --kill "docker kill kairox-cassandra-1" --start "docker start kairox-cassandra-1"

  --rounds N  repeat it (default 3); the fault does not show every time
  --falling   the newer values are smaller, not larger
"""
import argparse, base64, http.client, json, os, subprocess, sys, time
from urllib.parse import urlsplit

A = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
A.add_argument("--url", default="http://127.0.0.1:8080")
A.add_argument("--password", default=os.environ.get("KAIROX_ADMIN_PASSWORD"))
A.add_argument("--kill", required=True)
A.add_argument("--start", required=True)
A.add_argument("--rounds", type=int, default=3)
A.add_argument("--falling", action="store_true")
A = A.parse_args()
U = urlsplit(A.url)
AUTH = {"Authorization": "Basic " + base64.b64encode(f"admin:{A.password}".encode()).decode(), "Content-Type": "application/json"}


def ask(method, path, body=None):
    c = http.client.HTTPConnection(U.hostname, U.port or 80, timeout=60)
    try:
        c.request(method, path, None if body is None else json.dumps(body), AUTH)
        r = c.getresponse()
        return r.status, r.read()
    finally:
        c.close()


def waiting():
    lines = ask("GET", "/metrics")[1].decode().splitlines()
    return next(float(x.split()[1]) for x in lines if x.startswith("kairox_wal_backlog_records "))


bad = 0
for r in range(A.rounds):
    metric, want, sent = f"newest.{int(time.time())}", {}, 0
    start = int(time.time() * 1000) - 86_400_000
    subprocess.run(A.kill, shell=True, check=True, stdout=subprocess.DEVNULL)
    end = time.time() + 8
    while time.time() < end:
        sent += 1
        for block in range(40):
            points = [[start + block * 1000 + i, 100_000 - sent if A.falling else sent] for i in range(500)]
            code, text = ask("POST", "/api/v1/datapoints", [{"name": metric, "tags": {"a": "1"}, "datapoints": points}])
            if code != 204:
                sys.exit(f"write refused: {code} {text[:200]}")
            want.update(points)
    subprocess.run(A.start, shell=True, check=True, stdout=subprocess.DEVNULL)
    for _ in range(180):
        if waiting() == 0:
            break
        time.sleep(1)
    time.sleep(5)
    q = {"start_absolute": 0, "metrics": [{"name": metric}]}
    got = dict(json.loads(ask("POST", "/api/v1/datapoints/query", q)[1])["queries"][0]["results"][0]["values"])
    old = sum(got.get(t) != v for t, v in want.items())
    bad += old
    print(f"round {r + 1}: {len(want):,} readings sent {sent} times, {old:,} without the newest value", flush=True)
print("PASSED" if not bad else "FAILED")
sys.exit(bad > 0)
