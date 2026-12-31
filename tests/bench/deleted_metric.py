#!/usr/bin/env python3
"""Check that a deleted metric that is used again is found on every server.

The test behind the "deleted metrics in a cluster" report on the website:
https://kairox-db.github.io/KairoX/benchmarks/deleted-metric/

Python 3.9+, standard library only. Use a test cluster: it writes the metrics
deltest.* and deletes them at the end. It takes about 1 minute.

  python3 deleted_metric.py --one http://10.0.0.1:8080 --two http://10.0.0.2:8080 --password PW

Each case writes 20 metrics through both servers, deletes them through one,
writes one new reading to each at once, and reads them on both servers 3
seconds later. Right means: the new reading is there and the old ones are not.

Options:
  --one, --two URL  the two servers
  --password PW     admin password; leave out without sign-in
  --pause CMD       command that freezes server 2, such as
                    "ssh 10.0.0.2 docker pause kairox-kairox-1"
  --resume CMD      command that lets it go on. With both, server 2 is frozen
                    during the delete, so it cannot hear of it.
"""

import argparse
import base64
import json
import subprocess
import sys
import time
import urllib.error
import urllib.request

N = 20


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--one", required=True)
    ap.add_argument("--two", required=True)
    ap.add_argument("--password")
    ap.add_argument("--pause")
    ap.add_argument("--resume")
    a = ap.parse_args()
    if bool(a.pause) != bool(a.resume):
        ap.error("--pause and --resume go together")
    urls = [a.one.rstrip("/"), a.two.rstrip("/")]
    head = {"Content-Type": "application/json"}
    if a.password:
        head["Authorization"] = "Basic " + base64.b64encode(f"admin:{a.password}".encode()).decode()
    t0 = int(time.time() * 1000) - 3_600_000

    def call(server, method, path, body=None):
        data = None if body is None else json.dumps(body).encode()
        req = urllib.request.Request(urls[server] + path, data, head, method=method)
        try:
            with urllib.request.urlopen(req, timeout=60) as r:
                raw = r.read()
        except urllib.error.HTTPError as e:
            sys.exit(f"{method} {path} on server {server + 1}: {e.code} {e.read().decode(errors='replace')}")
        return json.loads(raw) if raw else None

    def write(server, metric, i):
        body = [{"name": metric, "tags": {"s": "1"}, "datapoints": [[t0 + i, 1.5]]}]
        call(server, "POST", "/api/v1/datapoints", body)

    def read(server, metric):
        q = {"start_absolute": t0 - 1, "metrics": [{"name": metric, "tags": {}}]}
        r = call(server, "POST", "/api/v1/datapoints/query", q)
        return [v[0] - t0 for res in r["queries"][0]["results"] for v in res["values"]]

    def case(title, delete_on, write_on, frozen=False):
        metrics = [f"deltest.{i}" for i in range(N)]
        for m in metrics:
            write(0, m, 0)
            write(1, m, 1)
        time.sleep(3)
        if frozen:
            subprocess.run(a.pause, shell=True, check=True)
            time.sleep(4)
        try:
            for m in metrics:
                call(delete_on, "DELETE", f"/api/v1/metric/{m}")
        finally:
            if frozen:
                subprocess.run(a.resume, shell=True, check=True)
        for m in metrics:
            write(write_on, m, 5)
        time.sleep(3)
        right = [sum(read(s, m) == [5] for m in metrics) for s in (0, 1)]
        print(f"{title:<62} {right[0]:>2} and {right[1]:>2} of {N}", flush=True)
        for m in metrics:
            call(0, "DELETE", f"/api/v1/metric/{m}")
        return right == [N, N]

    print(f"{'':<62} right on server 1 and 2")
    ok = case("Delete on server 1, write on server 1", 0, 0)
    ok &= case("Delete on server 1, write on server 2", 0, 1)
    ok &= case("Delete on server 2, write on server 1", 1, 0)
    if a.pause:
        ok &= case("Delete on server 1 while 2 is frozen, then write on server 2", 0, 1, True)
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
