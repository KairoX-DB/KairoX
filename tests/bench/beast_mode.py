#!/usr/bin/env python3
"""Load 79 million readings into KairoX over its public API and time a four-year query.

The test behind the "79 million readings" report on the website:
https://kairox-db.github.io/KairoX/benchmarks/long-range/

Python 3.8+, standard library only. Run it on the KairoX server itself, against
a test installation made with the release's install.sh: it fills the CPU and
adds three metrics (bench79m.*).

  python3 beast_mode.py load              generate the readings and write them
  sudo python3 beast_mode.py pack         compress them (the Compress history job)
  sudo python3 beast_mode.py time         time the four-year query, one at a time
  sudo python3 beast_mode.py crowd        4, 8 and 16 four-year queries at once,
                                          with short queries running meanwhile
  sudo python3 beast_mode.py clean        delete the three metrics

Options:
  --url URL          default http://127.0.0.1:8080
  --password PW      admin password; default: read from /etc/kairox/credentials.txt
  --beast on|off     set Beast mode first (KairoX 1.1.0 and later) and put it
                     back afterwards; without it the setting is left alone
  --runs N           time: timed runs (default 5), after one run that is shown
                     but not counted
  --days N           a smaller test: only the first N days (default 1461). Give
                     the same number to every command
  --work DIR         where the expected answers are kept (default ./beast-mode-data)
  --container NAME   for the memory column (default kairox-kairox-1)

The readings are generated from fixed seeds, so every machine gets the same
79,009,185 readings. While generating, the script computes each daily average
itself, and it checks every answer of KairoX against those.
"""

import argparse
import base64
import collections
import http.client
import json
import multiprocessing
import os
import re
import subprocess
import sys
import threading
import time
from urllib.parse import urlsplit

T0 = 1577836800000  # 2020-01-01 00:00 UTC
DAY = 86400000
METRICS = ["bench79m.meter1.power_w", "bench79m.meter2.power_w", "bench79m.meter3.power_w"]
TAGS = {"site": "bench"}
BATCH = 20000
MASK = (1 << 64) - 1
LONG_QUERY_DAYS = 1461  # 2020-01-01 to 2024-01-01


class Server:
    def __init__(self, url, password=None):
        u = urlsplit(url)
        self.host, self.port, self.tls = u.hostname, u.port, u.scheme == "https"
        self.auth = {}
        if password:
            token = base64.b64encode(f"admin:{password}".encode()).decode()
            self.auth = {"Authorization": f"Basic {token}"}

    def connect(self):
        cls = http.client.HTTPSConnection if self.tls else http.client.HTTPConnection
        return cls(self.host, self.port, timeout=900)

    def call(self, method, path, body=None, conn=None):
        c = conn or self.connect()
        if body is not None and not isinstance(body, (str, bytes)):
            body = json.dumps(body)
        c.request(method, path, body, {"Content-Type": "application/json", **self.auth})
        r = c.getresponse()
        return r.status, r.read()

    def ask(self, method, path, body=None):
        status, raw = self.call(method, path, body)
        if status >= 300:
            sys.exit(f"{method} {path} answered {status}: {raw[:300].decode(errors='replace')}")
        return json.loads(raw) if raw else None

    def metric(self, name):
        for line in self.call("GET", "/metrics")[1].decode().splitlines():
            if line.startswith(name) and line[len(name)] in " {":
                return float(line.split()[-1])
        return None


# ------------------------------------------------------------------- data --
def readings(meter, days):
    """One meter: a reading every 4.69 to 4.89 s; the power moves by up to 20 W each time."""
    x = (0x9E3779B97F4A7C15 * (meter + 1)) & MASK
    t, v, end = T0 + meter * 500, 800.0, T0 + days * DAY
    while t < end:
        x ^= (x << 13) & MASK
        x ^= x >> 7
        x ^= (x << 17) & MASK
        v = round(min(max(v + ((x >> 8) % 401) / 10.0 - 20.0, 0.0), 11000.0) * 10.0) / 10.0
        yield t, v
        t += 4693 + (x >> 40) % 201


def load_meter(args):
    meter, days, url, work = args
    server, name = Server(url), METRICS[meter]
    conn = server.connect()
    sums, counts, batch, sent, shown = [0.0] * days, [0] * days, [], 0, time.time()

    def send():
        nonlocal conn
        body = '[{"name":"%s","tags":%s,"datapoints":[%s]}]' % (name, json.dumps(TAGS), ",".join(batch))
        while True:
            status, raw = server.call("POST", "/api/v1/datapoints", body, conn)
            if status == 204:
                return
            if status not in (429, 503):  # 503: the write buffer is full, wait for Cassandra
                raise SystemExit(f"write answered {status}: {raw[:300]}")
            time.sleep(1)

    for t, v in readings(meter, days):
        d = (t - T0) // DAY
        sums[d] += v
        counts[d] += 1
        batch.append(f"[{t},{v!r}]")
        if len(batch) == BATCH:
            send()
            sent += BATCH
            batch.clear()
            if time.time() - shown > 30:
                shown = time.time()
                print(f"  {name}: {sent:,}", flush=True)
    if batch:
        send()
        sent += len(batch)
    with open(os.path.join(work, f"expected-{meter}.json"), "w") as f:
        json.dump({"count": sent, "avg": {T0 + d * DAY: sums[d] / counts[d] for d in range(days)}}, f)
    return sent


def load(a, server):
    os.makedirs(a.work, exist_ok=True)
    start = time.time()
    with multiprocessing.Pool(len(METRICS)) as pool:
        total = sum(pool.map(load_meter, [(m, a.days, a.url, a.work) for m in range(len(METRICS))], 1))
    took = time.time() - start
    print(f"{total:,} readings generated and accepted in {took:.0f} s ({total / took:,.0f}/s)")
    while server.metric("kairox_wal_backlog_records"):
        time.sleep(1)
    print(f"all of them stored in Cassandra after {time.time() - start:.0f} s")


def pack(a, server):
    # The job leaves readings written in its last minute for its next run.
    print("waiting 90 s, so that the job takes every reading")
    time.sleep(90)
    start = time.time()
    job = server.ask("POST", "/api/v1/jobs", {"type": "pack_blocks", "metrics": ["bench79m.*"], "min_age_hours": 24})
    while job["status"] in ("queued", "running"):
        time.sleep(2)
        job = server.ask("GET", f"/api/v1/jobs/{job['id']}")
    print(f"job {job['status']} after {time.time() - start:.0f} s")
    print(json.dumps(job.get("summary"), indent=2))
    if job["status"] != "succeeded":
        sys.exit(1)


# ---------------------------------------------------------------- queries --
def query(metrics, start, days, value, unit):
    aggregator = {"name": "avg", "sampling": {"value": value, "unit": unit}, "align_start_time": True}
    return json.dumps({
        "start_absolute": start,
        "end_absolute": start + days * DAY - 1,
        "metrics": [{"name": m, "aggregators": [aggregator]} for m in metrics],
    })


def timed(server, body):
    start = time.perf_counter()
    status, raw = server.call("POST", "/api/v1/datapoints/query", body)
    return time.perf_counter() - start, status, raw


def wrong_days(raw, expected):
    """How many daily averages differ from the ones computed while generating."""
    bad = 0
    for q, e in zip(json.loads(raw)["queries"], expected):
        got = {str(t): v for t, v in q["results"][0]["values"]}
        if q["sample_size"] != e["count"] or got.keys() != e["avg"].keys():
            bad += len(e["avg"])
        else:
            bad += sum(got[t] != v for t, v in e["avg"].items())
    return bad


def expected_answers(a):
    out = []
    for m in range(len(METRICS)):
        with open(os.path.join(a.work, f"expected-{m}.json")) as f:
            out.append(json.load(f))
    if len(out[0]["avg"]) != a.days:
        sys.exit(f"the data was loaded with --days {len(out[0]['avg'])}; give the same number here")
    return out


def in_container(a, script):
    try:
        p = subprocess.run(["docker", "exec", a.container, "bash", "-c", script], capture_output=True, text=True)
        return p.stdout if p.returncode == 0 else ""
    except OSError:
        return ""


FIND_KAIROX = 'for p in /proc/[0-9]*; do [ "$(cat $p/comm)" = kairox ] && break; done; '


def reset_peak_memory(a):
    in_container(a, FIND_KAIROX + "echo 5 > $p/clear_refs")


def peak_memory(a):
    m = re.search(r"VmHWM:\s+(\d+) kB", in_container(a, FIND_KAIROX + "cat $p/status"))
    return f"{int(m.group(1)) / 1024:,.0f} MB" if m else "not measured"


def median(values):
    s = sorted(values)
    n = len(s)
    return s[n // 2] if n % 2 else (s[n // 2 - 1] + s[n // 2]) / 2


def describe(a, server):
    version = json.loads(server.call("GET", "/api/v1/version")[1]).get("version")
    beast = server.metric("kairox_beast_mode")
    print(f"{version}, {os.cpu_count()} CPUs, Beast mode {'not in this version' if beast is None else 'on' if beast else 'off'}")


def time_queries(a, server):
    expected = expected_answers(a)
    total = sum(e["count"] for e in expected)
    describe(a, server)
    body = query(METRICS, T0, a.days, 1, "days")
    print(f"{a.days} days, average per day of 3 meters, {total:,} readings:")
    reset_peak_memory(a)
    times, bad = [], 0
    for i in range(a.runs + 1):
        took, status, raw = timed(server, body)
        if status != 200:
            sys.exit(f"  answered {status} after {took:.2f} s: {raw[:300].decode(errors='replace')}")
        wrong = wrong_days(raw, expected)
        bad += wrong
        print(f"  {'first run' if i == 0 else f'run {i}':9} {took:6.2f} s   wrong averages: {wrong} of {a.days * 3:,}", flush=True)
        times.append(took)
    if a.runs:
        t = times[1:]
        print(f"  median of {len(t)}: {median(t):.2f} s (fastest {min(t):.2f}, slowest {max(t):.2f}); "
              f"KairoX peak memory {peak_memory(a)}")
    return bad


def crowd(a, server):
    expected = expected_answers(a)
    describe(a, server)
    body = query(METRICS, T0, a.days, 1, "days")
    timed(server, body)  # warm up

    def short(k):
        return query(METRICS[:1], T0 + (k * 37 % (a.days - 1)) * DAY, 1, 10, "minutes")

    alone = [timed(server, short(k))[0] for k in range(50)]
    print(f"short query (one meter, one day, 10-minute averages) on its own: median {median(alone) * 1000:.0f} ms")
    bad = 0
    for n in (4, 8, 16):
        long_runs, short_runs, stop = [], [], threading.Event()
        reset_peak_memory(a)

        def short_client(i):
            k = i * 97
            while not stop.is_set():
                short_runs.append(timed(server, short(k))[:2])
                k += 1

        longs = [threading.Thread(target=lambda: long_runs.append(timed(server, body))) for _ in range(n)]
        shorts = [threading.Thread(target=short_client, args=(i,)) for i in range(4)]
        for t in longs:
            t.start()
        time.sleep(0.3)
        for t in shorts:
            t.start()
        for t in longs:
            t.join()
        stop.set()
        for t in shorts:
            t.join()
        good = sorted(r[0] for r in long_runs if r[1] == 200)
        wrong = sum(wrong_days(r[2], expected) for r in long_runs if r[1] == 200)
        bad += wrong
        ok = sorted(r[0] for r in short_runs if r[1] == 200)
        refused = collections.Counter(r[1] for r in short_runs if r[1] != 200)
        print(f"{n} four-year queries at once: {len(good)} answered, {n - len(good)} refused; "
              + (f"first after {good[0]:.1f} s, last after {good[-1]:.1f} s; " if good else "")
              + f"wrong averages: {wrong}; peak memory {peak_memory(a)}")
        if ok:
            print(f"   4 clients sending short queries meanwhile: {len(ok)} answered, median {median(ok) * 1000:.0f} ms, "
                  f"slowest {ok[-1]:.2f} s, refused {dict(refused) or 'none'}", flush=True)
        else:
            print(f"   4 clients sending short queries meanwhile: none answered, refused {dict(refused)}", flush=True)
    return bad


def clean(a, server):
    for m in METRICS:
        server.ask("DELETE", f"/api/v1/metric/{m}")
    print("deleted " + ", ".join(METRICS))


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("command", choices=["load", "pack", "time", "crowd", "clean"])
    p.add_argument("--url", default="http://127.0.0.1:8080")
    p.add_argument("--password")
    p.add_argument("--beast", choices=["on", "off"])
    p.add_argument("--runs", type=int, default=5)
    p.add_argument("--days", type=int, default=LONG_QUERY_DAYS)
    p.add_argument("--work", default="beast-mode-data")
    p.add_argument("--container", default="kairox-kairox-1")
    a = p.parse_args()
    if not a.password:
        try:
            with open("/etc/kairox/credentials.txt") as f:
                a.password = dict(l.strip().split("=", 1) for l in f if "=" in l and l[0] != "#").get("admin_password")
        except OSError:
            pass
    if not a.password and (a.command in ("pack", "clean") or a.beast):
        sys.exit("this needs the admin password: run with sudo, or give --password")
    server = Server(a.url, a.password)
    before = None
    if a.beast:
        before = server.metric("kairox_beast_mode")
        if before is None:
            sys.exit("this KairoX version has no Beast mode")
        server.ask("PATCH", "/api/v1/settings", {"values": {"performance.beast_mode": a.beast == "on"}})
    try:
        bad = {"load": load, "pack": pack, "time": time_queries, "crowd": crowd, "clean": clean}[a.command](a, server)
    finally:
        if before is not None:
            server.ask("PATCH", "/api/v1/settings", {"values": {"performance.beast_mode": bool(before)}})
    if bad:
        sys.exit(f"{bad} averages were wrong")


if __name__ == "__main__":
    main()
