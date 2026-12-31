#!/usr/bin/env python3
"""Readings, roll-ups, events, alarms and searches at the same time, while parts are killed.

The test behind the "everything together" report on the website:
https://kairox-db.github.io/KairoX/benchmarks/everything-together/

Python 3.9+, standard library only. Needs KairoX with the Events add-on.
Use a test installation: it kills what you name and leaves the metrics
together.* and the event streams together-* behind.

  python3 everything_together.py --password PW --seconds 180 \\
      --crash "docker kill kairox-events;docker start kairox-events" \\
      --crash "docker kill kairox-kairox-1;docker start kairox-kairox-1" \\
      --crash "docker kill kairox-cassandra-1;docker start kairox-cassandra-1"

The script keeps its own copy of everything KairoX answered as saved. At the
end it reads all of it back and compares: every reading with its value, every
hour of two roll-ups, every event once, every alarm step and the open alarms.
A refused or unanswered request is sent again, as a connector does.

  --url URL      default http://127.0.0.1:8080; repeat it for each server of a cluster
  --seconds N    how long data is sent (default 180); crashes are spread over it
  --readings N   readings per second (default 2000)
  --events N     events per second (default 130)
  --down N       seconds a killed part stays off (default 8)
"""
import argparse, base64, collections, http.client, json, os, random, statistics, subprocess, sys, threading, time
from urllib.parse import urlsplit

A = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
A.add_argument("--url", action="append")
A.add_argument("--password", default=os.environ.get("KAIROX_ADMIN_PASSWORD"))
A.add_argument("--seconds", type=int, default=180)
A.add_argument("--readings", type=int, default=2000)
A.add_argument("--events", type=int, default=130)
A.add_argument("--crash", action="append", default=[], metavar="KILL;START")
A.add_argument("--down", type=float, default=8)
A = A.parse_args()
URLS = [urlsplit(u) for u in A.url or ["http://127.0.0.1:8080"]]
AUTH = {"Authorization": "Basic " + base64.b64encode(f"admin:{A.password}".encode()).decode(), "Content-Type": "application/json"}
RUN = f"{int(time.time()):x}"
M, STREAM, HOUR, SENSORS, SENDERS = f"together.{RUN}", f"together-{RUN}", 3_600_000, 40, 4
T0 = time.time()
stop, lock = threading.Event(), threading.Lock()
failed = collections.Counter()   # what was refused or not answered, by kind and answer
slow = collections.defaultdict(list)


def ask(server, method, path, body=None, timeout=30):
    u = URLS[server % len(URLS)]
    c = http.client.HTTPConnection(u.hostname, u.port or 80, timeout=timeout)
    try:
        c.request(method, path, None if body is None else json.dumps(body), AUTH)
        r = c.getresponse()
        t = r.read()
        return r.status, (json.loads(t) if t[:1] in (b"{", b"[") else None), r.getheader("X-KairoX-Partial")
    finally:
        c.close()


def push(kind, server, path, body):
    """The same again, at the next server, until it is saved."""
    first = time.time()
    while True:
        try:
            code, out, _ = ask(server, "POST", path, body)
        except (OSError, http.client.HTTPException):
            code, out = "no answer", None
        if code in (200, 202, 204):
            slow[kind].append(time.time() - first)
            return code
        failed[f"{kind}: {code}"] += 1
        if isinstance(code, int) and code < 500 and code not in (401, 429):
            print(f"REFUSED {path}: {code} {out}", flush=True)
            os._exit(1)
        server += 1
        time.sleep(0.2)


def read(path, body, limit=120, method="POST"):
    """A complete answer, for the comparison at the end."""
    end = time.time() + limit
    while True:
        try:
            code, out, partial = ask(0, method, path, body, 120)
            if code in (200, 201, 204) and not partial:
                return out
        except (OSError, http.client.HTTPException) as e:
            code, out, partial = "no answer", str(e), None
        if time.time() > end:
            sys.exit(f"FAILED {path}: {code} {str(out)[:300]}, partial: {partial}")
        time.sleep(1)


# ---- senders ----
sent = [dict() for _ in range(SENSORS)]          # sensor -> {time: value}
flow = {"live": {}, "late": {}}                  # logger -> {time: value}
trace = collections.defaultdict(list)            # (logger, time) -> what was sent, for the report of a difference
events, alarms, codes = {}, {}, collections.Counter()


def readings(w):
    mine, last, n = range(w, SENSORS, SENDERS), int(time.time() * 1000), 0
    per = A.readings // SENDERS // 5 // len(mine)    # five requests a second
    while not stop.is_set():
        due = T0 + n / 5
        time.sleep(max(0, due - time.time()))
        t = max(last + 1, int(time.time() * 1000) - per)
        points = {s: [[t + i, (t + i) * 7 % 100_003 / 8] for i in range(per)] for s in mine}
        last = t + per
        push("readings", w, "/api/v1/datapoints", [{"name": f"{M}.fast", "tags": {"sensor": str(s)}, "datapoints": p} for s, p in points.items()])
        for s, p in points.items():
            sent[s].update(p)
        n += 1


def note(logger, what, points):
    at = round(time.time() - T0, 1)
    for t, v in points:
        trace[(logger, t)].append((at, what, v))


def flows():
    """Two loggers of one flow: one sends now, one sends the last two days, corrects and deletes."""
    rnd = random.Random(1)
    while not stop.is_set():
        for logger in flow:
            now = int(time.time() * 1000)
            at = now if logger == "live" else now - rnd.randrange(HOUR, 48 * HOUR)
            p = [[at + i * 1000, rnd.randrange(100)] for i in range(1 if logger == "live" else rnd.randrange(1, 300))]
            push("late readings", 0, "/api/v1/datapoints", [{"name": f"{M}.flow", "tags": {"logger": logger}, "datapoints": p}])
            flow[logger].update(p)
            note(logger, "sent", p)
        if rnd.random() < 0.3:
            p = [[t, rnd.randrange(100)] for t in rnd.sample(sorted(flow["late"]), min(5, len(flow["late"])))]
            push("corrections", 0, "/api/v1/datapoints/corrections", [{"name": f"{M}.flow", "tags": {"logger": "late"}, "datapoints": p}])
            flow["late"].update(p)
            note("late", "corrected", p)
        stop.wait(0.5)


def event_sender():
    n, size = 0, max(1, A.events // 10)
    while not stop.is_set():
        time.sleep(max(0, T0 + n / A.events - time.time()))
        us = int(time.time() * 1e6)
        batch = [{"time": us + i, "id": f"e{n + i}", "source": f"P{(n + i) % 20}", "category": "action", "severity": 300, "message": f"event {n + i}"} for i in range(size)]
        codes[push("events", n // size, "/api/v1/events", {"stream": STREAM, "events": batch})] += size
        events.update((e["id"], e) for e in batch)
        n += size


def alarm_sender():
    n = 0
    while not stop.is_set():
        steps = []
        for i in range(n, n + 5):
            name = f"A{i % 50}"
            done = alarms.setdefault(name, [])
            action = ("raised", "acknowledged", "cleared")[(len(done) + i % 50) % 3]
            done.append(action)
            steps.append({"alarm": name, "time": int(time.time() * 1e6) + i % 5, "id": f"s{i}", "action": action, "user": "test"})
        push("alarm steps", n // 5, "/api/v1/alarms", {"stream": STREAM + "-alarms", "alarms": steps})
        n += 5
        stop.wait(0.2)


def searches(k):
    kinds = {
        "average of 40 sensors, 10 minutes": ("/api/v1/datapoints/query", lambda now: {"start_absolute": now - 600_000, "metrics": [{"name": f"{M}.fast", "aggregators": [{"name": "avg", "sampling": {"value": 10, "unit": "seconds"}}]}]}),
        "one sensor, last minute, every reading": ("/api/v1/datapoints/query", lambda now: {"start_absolute": now - 60_000, "metrics": [{"name": f"{M}.fast", "tags": {"sensor": ["7"]}}]}),
        "events of one source": ("/api/v1/events/query", lambda now: {"filter": {"streams": [STREAM], "sources": ["P3"]}, "limit": 500}),
        "open alarms": ("/api/v1/alarms/active", lambda now: {"filter": {"streams": [STREAM + "-alarms"]}, "limit": 1000}),
    }
    while not stop.is_set():
        for name, (path, body) in kinds.items():
            t = time.time()
            try:
                code = ask(k, "POST", path, body(int(t * 1000)))[0]
            except (OSError, http.client.HTTPException):
                code = "no answer"
            if code == 200:
                slow[name].append(time.time() - t)
            else:
                failed[f"searches: {code}"] += 1
        stop.wait(0.5)


def rollup(name, late):
    read("/api/v1/rollups", {"name": name, "recalculate_late": late, "execution_interval": {"value": 1, "unit": "hours"}, "rollups": [{"save_as": name, "query": {
        "start_relative": {"value": 3, "unit": "days"}, "metrics": [{"name": f"{M}.flow", "group_by": [{"name": "tag", "tags": ["logger"]}],
        "aggregators": [{"name": "sum", "sampling": {"value": 1, "unit": "hours"}}]}]}}]})


# ---- run ----
rollup(f"{M}.hourly", True)
rollup(f"{M}.hourly_off", False)
threads = [threading.Thread(target=f, args=a, daemon=True) for f, a in
           [(readings, (w,)) for w in range(SENDERS)] + [(flows, ()), (event_sender, ()), (alarm_sender, ()), (searches, (0,)), (searches, (1,))]]
T0 = time.time()
for t in threads:
    t.start()
gap = A.seconds / (len(A.crash) + 1)
for i, c in enumerate(A.crash):
    kill, start = c.split(";", 1)
    time.sleep(max(0, T0 + gap * (i + 1) - time.time()))
    print(f"{time.time() - T0:5.0f} s  {kill}", flush=True)
    subprocess.run(kill, shell=True, check=True, stdout=subprocess.DEVNULL)
    time.sleep(A.down)
    subprocess.run(start, shell=True, check=True, stdout=subprocess.DEVNULL)
time.sleep(max(0, T0 + A.seconds - time.time()))
stop.set()
for t in threads:
    t.join(300)
    if t.is_alive():
        sys.exit("FAILED: a sender could not deliver within 5 minutes")
ran = time.time() - T0
print(f"sent for {ran:.0f} s; reading everything back", flush=True)
time.sleep(5)
bad = 0


def say(ok, text):
    global bad
    bad += not ok
    print(("PASS  " if ok else "FAIL  ") + text, flush=True)


def until(check, limit=120):
    """What is not right yet gets time to catch up; the last answer counts."""
    t = time.time()
    while True:
        ok, text = check()
        if ok or time.time() - t > limit:
            return ok, text + f" ({time.time() - t:.0f} s after the first look)"
        time.sleep(3)


def series(metric, tag, aggregators=[]):
    r = read("/api/v1/datapoints/query", {"start_absolute": 0, "metrics": [{"name": metric, "group_by": [{"name": "tag", "tags": [tag]}], "aggregators": aggregators}]})
    return {x["tags"][tag][0]: dict(x["values"]) for x in r["queries"][0]["results"] if x["values"]}


def all_readings():
    got = {}
    for s in range(SENSORS):
        r = read("/api/v1/datapoints/query", {"start_absolute": 0, "metrics": [{"name": f"{M}.fast", "tags": {"sensor": [str(s)]}}]})
        got[s] = dict(r["queries"][0]["results"][0]["values"])
    n = sum(map(len, sent))
    gone = [t for s in range(SENSORS) for t in sent[s] if t not in got[s]]
    wrong = sum(got[s].get(t, v) != v for s in range(SENSORS) for t, v in sent[s].items())
    more = sum(len(got[s].keys() - sent[s].keys()) for s in range(SENSORS))
    at = f", sent {min(gone) / 1000 - T0:.1f} to {max(gone) / 1000 - T0:.1f} s into the run" if gone else ""
    return not (gone or wrong or more), f"readings: {n:,} saved, {len(gone)} missing, {wrong} wrong, {more} too many{at}"


def all_flows():
    got = series(f"{M}.flow", "logger")
    off = [(k, t, trace[(k, t)], got.get(k, {}).get(t)) for k, r in flow.items() for t, v in r.items() if got.get(k, {}).get(t) != v]
    more = sum(len(got.get(k, {}).keys() - r.keys()) for k, r in flow.items())
    for d in off[:10]:
        print("      logger {}, time {}: {}, but KairoX has {}".format(*d), flush=True)
    return not off and not more, f"late readings and corrections: {sum(map(len, flow.values())):,} saved, {len(off)} missing or wrong, {more} too many"


def hours(name):
    cut, want = int(time.time() * 1000) // HOUR * HOUR, collections.Counter()
    for logger, r in flow.items():
        for t, v in r.items():
            if t < cut:
                want[(logger, t // HOUR * HOUR)] += v
    got = {(l, t): v for l, x in series(f"{M}.{name}", "logger").items() for t, v in x.items() if t < cut}
    return len(want), sum(want.get(k) != got.get(k) for k in want.keys() | got.keys())


def late():
    n, wrong = hours("hourly")
    return n > 0 and not wrong, f"roll-up that follows late readings: {n} hours, {wrong} wrong"


def pages(what, stream, f):
    out, after = [], None
    while True:
        p = read(f"/api/v1/{what}/query", {"filter": {"streams": [stream], "from": int((T0 - 60) * 1e6), **f}, "limit": 5000, **({"after": after} if after else {})})
        out += p[what]
        after = p["next"]
        if not after:
            return out


def all_events(f, name):
    got = collections.Counter(e["id"] for e in pages("events", STREAM, f))
    gone, double = len(events.keys() - got.keys()), sum(got.values()) - len(got)
    return not gone and not double and len(got) == len(events), f"events, {name}: {len(events):,} saved, {gone} missing, {double} double"


def as_readings():
    want = {(e["source"], e["time"] // 1000) for e in events.values()}
    r = read("/api/v1/datapoints/query", {"start_absolute": int(T0 * 1000) - 60_000, "metrics": [{"name": "events", "tags": {"stream": [STREAM]}, "group_by": [{"name": "tag", "tags": ["source"]}]}]})
    got = {(x["tags"]["source"][0], t) for x in r["queries"][0]["results"] if x["values"] for t, _ in x["values"]}
    return got >= want, f"events as readings: {len(want):,} expected, {len(want - got)} missing"


def all_alarms():
    got = collections.Counter(a["alarm"] for a in pages("alarms", STREAM + "-alarms", {}))
    want = {k: len(v) for k, v in alarms.items()}
    state = {"raised": (True, False), "acknowledged": (True, True)}
    open_now = {k: state[v[-1]] for k, v in alarms.items() if v[-1] != "cleared"}
    p = read("/api/v1/alarms/active", {"filter": {"streams": [STREAM + "-alarms"]}, "limit": 1000})
    is_open = {a["alarm"]: (a["active"], a["acknowledged"]) for a in p["alarms"]}
    off = sum(abs(want.get(k, 0) - got.get(k, 0)) for k in want.keys() | got.keys())
    wrong = sum(open_now.get(k) != is_open.get(k) for k in open_now.keys() | is_open.keys())
    return not off and not wrong, f"alarms: {sum(want.values()):,} steps saved, {off} missing or double; {len(open_now)} open, {wrong} wrong"


for check in (all_readings, all_flows, late, lambda: all_events({}, "by time"), lambda: all_events({"sources": [f"P{i}" for i in range(20)]}, "by source"), as_readings, all_alarms):
    say(*until(check))
n, wrong = hours("hourly_off")
print(f"      the same roll-up with the switch off: {n - wrong} of {n} hours right")
print("events answered 200 (in the database):", codes[200], " 202 (on this server's disk):", codes[202])
print("sent again or failed:", dict(failed))
print(f"{'':42}{'number':>8}{'median':>9}{'95 %':>9}{'slowest':>9}")
for k, v in slow.items():
    v.sort()
    print(f"{k:42}{len(v):8}{statistics.median(v):8.3f}s{v[int(len(v) * .95)]:8.3f}s{v[-1]:8.2f}s")
print("PASSED" if not bad else "FAILED")
sys.exit(bad > 0)
