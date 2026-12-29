#!/usr/bin/env python3
"""Check that roll-ups follow late, corrected and deleted readings.

The test behind the "late values in roll-ups" report on the website:
https://kairox-db.github.io/KairoX/benchmarks/late-rollups/

Python 3.9+, standard library only. Use a test installation: it writes the
metrics late.* and deletes them at the end. It takes about 6 minutes.

  python3 late_rollups.py --password PW

The script keeps its own copy of every reading it sends, calculates each hourly
and daily value from that copy, and compares all of them with KairoX.

  1. week    a data logger is offline for 7 days, then sends one reading a
             second for that time. Two roll-ups: switch on, and switch off.
  2. mix     random late readings, corrections and deletes.
  3. crash   KairoX is killed in the middle of an upload and started again.
             Only with --kill and --start.

Options:
  --url URL        default http://127.0.0.1:8080
  --password PW    admin password
  --kill CMD       command that kills KairoX without a clean stop, such as
                   "docker kill kairox-kairox-1"
  --start CMD      command that starts it again
  --seed N         another set of random changes (default 1)
  --keep           leave the metrics and roll-ups in place
"""

import argparse
import base64
import datetime
import http.client
import json
import random
import subprocess
import sys
import time
import zoneinfo
from urllib.parse import urlsplit

HOUR = 3_600_000
ZONE = zoneinfo.ZoneInfo("Asia/Kolkata")


class Server:
    def __init__(self, url, password):
        u = urlsplit(url)
        self.host, self.port = u.hostname, u.port or 80
        self.auth = "Basic " + base64.b64encode(f"admin:{password}".encode()).decode()

    def call(self, method, path, body=None):
        c = http.client.HTTPConnection(self.host, self.port, timeout=300)
        try:
            data = None if body is None else json.dumps(body, separators=(",", ":"))
            c.request(method, path, data, {"Authorization": self.auth, "Content-Type": "application/json"})
            r = c.getresponse()
            text = r.read()
            if r.status >= 300:
                raise RuntimeError(f"{method} {path}: {r.status} {text[:300]!r}")
            return json.loads(text) if text else None
        finally:
            c.close()

    def wait_up(self):
        for _ in range(120):
            try:
                self.call("GET", "/api/v1/rollups")
                return
            except (OSError, RuntimeError, http.client.HTTPException):
                time.sleep(1)
        sys.exit("KairoX did not come back")


class Test:
    def __init__(self, server, metric):
        self.s, self.metric = server, metric
        self.readings = {}  # logger -> {time: value}

    def write(self, logger, points):
        self.s.call("POST", "/api/v1/datapoints",
                    [{"name": self.metric, "tags": {"logger": logger}, "datapoints": points}])
        self.readings.setdefault(logger, {}).update(points)

    def correct(self, logger, points):
        self.s.call("POST", "/api/v1/datapoints/corrections",
                    [{"name": self.metric, "tags": {"logger": logger}, "datapoints": points}])
        self.readings[logger].update(points)

    def delete(self, logger, start, end):
        self.s.call("POST", "/api/v1/datapoints/delete", {
            "start_absolute": start, "end_absolute": end,
            "metrics": [{"name": self.metric, "tags": {"logger": [logger]}}]})
        r = self.readings[logger]
        for t in [t for t in r if start <= t <= end]:
            del r[t]

    def rollup(self, unit, late):
        name = f"{self.metric}.sum_{unit}" + ("" if late else "_off")
        self.s.call("POST", "/api/v1/rollups", {
            "name": name, "recalculate_late": late,
            "execution_interval": {"value": 1, "unit": unit},
            "rollups": [{"save_as": name, "query": {
                "start_relative": {"value": 1, "unit": "days"}, "time_zone": ZONE.key,
                "metrics": [{"name": self.metric, "group_by": [{"name": "tag", "tags": ["logger"]}],
                             "aggregators": [{"name": "sum", "sampling": {"value": 1, "unit": unit}}]}]}}]})
        return name

    def expected(self, unit):
        """Every finished period, calculated from the script's own copy."""
        cut = begin(unit, now())
        out = {}
        for logger, r in self.readings.items():
            last, start = None, None
            for t in sorted(r):
                # All periods begin at full half hours (India is UTC+5:30).
                if t // (HOUR // 2) != last:
                    last, start = t // (HOUR // 2), begin(unit, t)
                if start < cut:
                    out[(logger, start)] = out.get((logger, start), 0) + r[t]
        return out

    def stored(self, name, unit):
        cut = begin(unit, now())
        q = {"start_absolute": 0, "metrics": [{"name": name, "group_by": [{"name": "tag", "tags": ["logger"]}]}]}
        out = {}
        for res in self.s.call("POST", "/api/v1/datapoints/query", q)["queries"][0]["results"]:
            for t, v in res["values"]:
                if t < cut:
                    out[(res["tags"]["logger"][0], t)] = v
        return out

    def wrong(self, name, unit):
        want, got = self.expected(unit), self.stored(name, unit)
        return len(want), sum(want.get(k) != got.get(k) for k in want.keys() | got.keys())

    def until_right(self, names, limit=240):
        """Seconds until every value is right."""
        t0 = time.time()
        while True:
            result = {n: self.wrong(n, u) for n, u in names.items()}
            if not any(w for _, w in result.values()) or time.time() - t0 > limit:
                return time.time() - t0, result
            time.sleep(2)


def now():
    return int(time.time() * 1000)


def begin(unit, t):
    d = datetime.datetime.fromtimestamp(t / 1000, ZONE).replace(minute=0, second=0, microsecond=0)
    if unit == "days":
        d = d.replace(hour=0)
    return int(d.timestamp() * 1000)


def report(result, seconds):
    ok = True
    for name, (values, wrong) in result.items():
        print(f"   {name}: {values} finished values, {wrong} wrong or missing")
        ok &= wrong == 0 and values > 0
    print(f"   {'all right' if ok else 'NOT RIGHT'} {seconds:.0f} s after the last change", flush=True)
    return ok


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("--url", default="http://127.0.0.1:8080")
    a.add_argument("--password", required=True)
    a.add_argument("--kill")
    a.add_argument("--start")
    a.add_argument("--seed", type=int, default=1)
    a.add_argument("--keep", action="store_true")
    a = a.parse_args()
    s, rnd, ok = Server(a.url, a.password), random.Random(a.seed), True
    parts = [Test(s, f"late.{p}") for p in ("week", "mix", "crash")]
    week, mix, crash = parts
    for t in parts:
        t.names = {t.rollup("hours", True): "hours", t.rollup("days", True): "days"}
    off = week.rollup("hours", False)
    print("Six roll-ups with the switch on, one with it off. Waiting for their first run (50 s)...", flush=True)
    time.sleep(50)

    print("1. A logger is offline for 7 days, then sends one reading a second", flush=True)
    end = begin("hours", now())
    start, t0, sent = end - 7 * 24 * HOUR, time.time(), 0
    for at in range(start, end, 20_000 * 1000):
        points = [[t, rnd.randrange(100)] for t in range(at, min(at + 20_000 * 1000, end), 1000)]
        week.write("A", points)
        sent += len(points)
    print(f"   {sent:,} readings sent in {time.time() - t0:.0f} s", flush=True)
    seconds, result = week.until_right(week.names)
    ok &= report(result, seconds)
    values, wrong = week.wrong(off, "hours")
    print(f"   with the switch off: {values - wrong} of {values} hours right", flush=True)

    print("2. Random late readings, corrections and deletes", flush=True)
    counts = {"late": 0, "correct": 0, "delete": 0}
    span = 30 * 24 * HOUR
    t0 = time.time()
    # Longer than a minute, so that periods are recalculated while changes go on.
    while time.time() - t0 < 100:
        logger = rnd.choice("ABC")
        at = now() - rnd.randrange(span)
        have = list(mix.readings.get(logger, {}))
        kind = rnd.choices(["late", "correct", "delete"], [6, 3, 1])[0]
        if kind == "late" or not have:
            kind = "late"
            mix.write(logger, [[at + i * 1000, rnd.randrange(100)] for i in range(rnd.randrange(1, 200))])
        elif kind == "correct":
            mix.correct(logger, [[t, rnd.randrange(100)] for t in rnd.sample(have, min(len(have), 5))])
        else:
            mix.delete(logger, at, at + rnd.randrange(24 * HOUR))
        counts[kind] += 1
        time.sleep(0.05)
    print(f"   {counts['late']} late uploads, {counts['correct']} corrections, {counts['delete']} deletes", flush=True)
    seconds, result = mix.until_right(mix.names)
    ok &= report(result, seconds)

    if a.kill and a.start:
        print("3. KairoX is killed during an upload", flush=True)
        batches = [[[t, rnd.randrange(100)] for t in range(at, at + HOUR, 1000)]
                   for at in range(start, start + 100 * HOUR, HOUR)]
        for i, points in enumerate(batches):
            crash.write("A", points)
            if i in (30, 60, 90):
                subprocess.run(a.kill, shell=True, check=True, stdout=subprocess.DEVNULL)
                subprocess.run(a.start, shell=True, check=True, stdout=subprocess.DEVNULL)
                s.wait_up()
        print("   100 hours sent, killed 3 times", flush=True)
        seconds, result = crash.until_right(crash.names)
        ok &= report(result, seconds)

    if not a.keep:
        for r in s.call("GET", "/api/v1/rollups"):
            if r["name"].startswith("late."):
                s.call("DELETE", f"/api/v1/rollups/{r['id']}")
        for m in s.call("GET", "/api/v1/metricnames")["results"]:
            if m.startswith("late."):
                s.call("DELETE", f"/api/v1/metric/{m}")
    print("PASSED" if ok else "FAILED")
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
