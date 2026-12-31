#!/usr/bin/env python3
"""Arrays, mixed metrics and locked metrics while parts are killed, then roll-ups, compression, export, import and delete.

The test behind "The new data types" in the "everything together" report:
https://kairox-db.github.io/KairoX/benchmarks/everything-together/

Python 3.9+, standard library only. Use a test
installation: it kills what you name and leaves the metrics types.* behind.

  python3 types_together.py --password PW --seconds 90 \\
      --crash "docker kill kairox-kairox-1;docker start kairox-kairox-1" \\
      --crash "docker kill kairox-cassandra-1;docker start kairox-cassandra-1"

  --url URL      default http://127.0.0.1:8080; repeat it for each server of a cluster
  --seconds N    how long data is sent (default 90); crashes are spread over it
  --down N       seconds a killed part stays off (default 8)
"""
import argparse, base64, collections, http.client, json, os, random, subprocess, sys, threading, time
from urllib.parse import quote, urlsplit

A = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
A.add_argument("--url", action="append")
A.add_argument("--password", default=os.environ.get("KAIROX_ADMIN_PASSWORD"))
A.add_argument("--seconds", type=int, default=90)
A.add_argument("--crash", action="append", default=[], metavar="KILL;START")
A.add_argument("--down", type=float, default=8)
A = A.parse_args()
URLS = [urlsplit(u) for u in A.url or ["http://127.0.0.1:8080"]]
AUTH = {"Authorization": "Basic " + base64.b64encode(f"admin:{A.password}".encode()).decode()}
M, HOUR = f"types.{int(time.time()):x}", 3_600_000
SERIES = [str(i) for i in range(8)]         # enough for every server to own some
stop, failed, bad = threading.Event(), collections.Counter(), 0


def ask(server, method, path, body=None, timeout=60, kind="application/json"):
    u = URLS[server % len(URLS)]
    c = http.client.HTTPConnection(u.hostname, u.port or 80, timeout=timeout)
    try:
        c.request(method, path, body if body is None or isinstance(body, bytes) else json.dumps(body), {**AUTH, "Content-Type": kind})
        r = c.getresponse()
        t = r.read()
        try:
            out = json.loads(t)
        except ValueError:
            out = t
        return r.status, out, r.getheader("X-KairoX-Partial")
    finally:
        c.close()


def push(server, body):
    """Again, at the next server, until KairoX saves or refuses it."""
    while True:
        try:
            code, out, _ = ask(server, "POST", "/api/v1/datapoints", body, 30)
        except (OSError, http.client.HTTPException):
            code, out = "no answer", None
        if code in (204, 400):
            return code, out
        failed[code] += 1
        server += 1
        time.sleep(0.2)


def read(path, body=None, method="POST", limit=120, server=0):
    end = time.time() + limit
    while True:
        try:
            code, out, partial = ask(server, method, path, body, 120)
        except (OSError, http.client.HTTPException) as e:
            code, out, partial = "no answer", e, None
        if code in (200, 201, 202, 204) and not partial:
            return out
        if time.time() > end:
            sys.exit(f"FAILED {path}: {code} {str(out)[:300]}")
        time.sleep(1)


def say(ok, text):
    global bad
    bad += not ok
    print(("PASS  " if ok else "FAIL  ") + text, flush=True)


def until(check, limit=90):
    t = time.time()
    while True:
        ok, text = check()
        if ok or time.time() - t > limit:
            return say(ok, text)
        time.sleep(3)


def kind(v):
    return "bool" if isinstance(v, bool) else "string" if isinstance(v, str) else "array" if isinstance(v, list) else "number"


def stored(metric, server=0, aggregators=[]):
    """{series: {time: value}}, and whether each result held one type only."""
    r = read("/api/v1/datapoints/query", {"start_absolute": 0, "metrics": [{"name": f"{M}.{metric}", "aggregators": aggregators, "group_by": [{"name": "tag", "tags": ["s"]}]}]}, server=server)
    got, clean = collections.defaultdict(dict), True
    for x in r["queries"][0]["results"]:
        if x["values"]:
            clean &= len({kind(v) for _, v in x["values"]}) == 1
            for t, v in x["values"]:
                clean &= t not in got[x["tags"]["s"][0]]
                got[x["tags"]["s"][0]][t] = v
    return got, clean


# ---- what is sent, and what KairoX confirmed
sent = {m: {s: {} for s in SERIES} for m in ("array", "mixed", "locked", "late")}
refused = accepted_wrong = 0
rnd = random.Random(3)


def wave(t):
    return [round((t + i * 37) % 1009 / 7, 3) for i in range(t % 200 + 1)]


def any_type(t):
    return (t % 1000, t % 1000 / 8 + .01, "ERROR", t % 2 == 0, "RUNNING")[t % 5]


def sender(metric, make):
    global refused, accepted_wrong
    n = 0
    while not stop.is_set():
        now = int(time.time() * 1000) - n % 3 * 3 * HOUR    # also in past hours, which get compressed later
        body, good = [], {}
        for s in SERIES:
            p = [[now + i, make(now + i)] for i in range(20)]
            good[s] = dict(map(tuple, p)) if metric != "array" else {t: v for t, v in p}
            body.append({"name": f"{M}.{metric}", "tags": {"s": s}, "datapoints": p})
        wrong = metric == "locked" and n % 2 == 0
        if wrong:       # one wrong value in the middle of good ones, at a time of its own
            body[n // 2 % len(SERIES)]["datapoints"].insert(5, [now + 25, ("ERROR", True, [1, 2])[n // 2 % 3]])
        code, out = push(n, body)
        if wrong and code == 400 and "saved" in str(out):
            refused += 1
        elif wrong or code != 204:
            accepted_wrong += 1
            print("      unexpected answer:", code, str(out)[:200], flush=True)
        for s in SERIES:
            sent[metric][s].update(good[s])
        n += 1
        stop.wait(0.25)


def late_sender():
    """Readings of the last two days, with a text among them now and then."""
    n = 0
    while not stop.is_set():
        s, at = rnd.choice(SERIES), int(time.time() * 1000) - rnd.randrange(HOUR, 48 * HOUR)
        p = [[at + i * 1000, "ERROR" if i % 7 == 3 else rnd.randrange(100)] for i in range(rnd.randrange(1, 200))]
        push(n, [{"name": f"{M}.late", "tags": {"s": s}, "datapoints": p}])
        sent["late"][s].update(map(tuple, p))
        n += 1
        stop.wait(0.3)


read("/api/v1/type-locks", {"metric": f"{M}.locked", "type": "number"})
read("/api/v1/rollups", {"name": f"{M}.hourly", "recalculate_late": True, "execution_interval": {"value": 1, "unit": "hours"}, "rollups": [{"save_as": f"{M}.hourly", "query": {
    "start_relative": {"value": 3, "unit": "days"}, "metrics": [{"name": f"{M}.late", "group_by": [{"name": "tag", "tags": ["s"]}],
    "aggregators": [{"name": "sum", "sampling": {"value": 1, "unit": "hours"}}]}]}}]})
threads = [threading.Thread(target=sender, args=a, daemon=True) for a in (("array", wave), ("mixed", any_type), ("locked", lambda t: t % 997 / 4))] + [threading.Thread(target=late_sender, daemon=True)]
T0 = time.time()
for t in threads:
    t.start()
for i, c in enumerate(A.crash):
    kill, start = c.split(";", 1)
    time.sleep(max(0, T0 + A.seconds / (len(A.crash) + 1) * (i + 1) - time.time()))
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
ended = time.time()


def compare(metric, server=0, what=""):
    got, clean = stored(metric, server)
    want = sent[metric]
    gone = sum(t not in got[s] for s in SERIES for t in want[s])
    wrong = sum(t in got[s] and (got[s][t] != v or kind(got[s][t]) != kind(v)) for s in SERIES for t, v in want[s].items())
    more = sum(len(got[s].keys() - want[s].keys()) for s in SERIES)
    return not (gone or wrong or more) and clean, f"{metric}{what}, server {server % len(URLS) + 1}: {sum(map(len, want.values())):,} values, {gone} missing, {wrong} wrong, {more} too many, one type per result: {clean}"


def all_same(what=""):
    for metric in sent:
        for server in range(len(URLS)):
            until(lambda: compare(metric, server, what))


all_same()
say(refused > 0 and not accepted_wrong, f"locked metric: {refused} requests with a wrong value refused and their good values saved, {accepted_wrong} let through")


def hourly():
    cut, want = int(time.time() * 1000) // HOUR * HOUR, collections.Counter()
    for s in SERIES:
        for t, v in sent["late"][s].items():
            if t < cut and v != "ERROR":
                want[(s, t // HOUR * HOUR)] += v
    got = {(s, t): v for s, x in stored("hourly")[0].items() for t, v in x.items() if t < cut}
    return bool(want) and got == dict(want), f"roll-up of late readings with texts among them: {len(want)} hours, {sum(want.get(k) != got.get(k) for k in want.keys() | got.keys())} wrong"


until(hourly, 120)
numbers = [v for s in SERIES for v in sent["mixed"][s].values() if kind(v) == "number"]
day = {"value": 10, "unit": "years"}
r = read("/api/v1/datapoints/query", {"start_absolute": 0, "metrics": [{"name": f"{M}.mixed", "aggregators": [{"name": a, "sampling": day}]} for a in ("sum", "count")]})["queries"]
total = sum(v for _, v in r[0]["results"][0]["values"])
say(len(r[0]["results"]) == 1 and abs(total - sum(numbers)) < 1e-6 * sum(numbers), "sum of the mixed metric: only its numbers")
counts = [sum(v for _, v in x["values"]) for x in r[1]["results"]]
want = collections.Counter(kind(v) for s in SERIES for v in sent["mixed"][s].values())
say(counts == [want["number"], want["bool"], want["string"]], f"count of the mixed metric: {counts} for number, bool, string")


# ---- compression: hours with one type, several types and arrays
def job(body, path="/api/v1/jobs", kind="application/json"):
    id = None
    code, out, _ = ask(0, "POST", path, body, 120, kind)
    if code >= 300:
        sys.exit(f"FAILED job: {code} {out}")
    while True:
        j = read(f"/api/v1/jobs/{out['id']}", method="GET")
        if j.get("status", j.get("state")) not in ("queued", "running", "pending"):
            return j
        time.sleep(0.5)


time.sleep(max(0, ended + 65 - time.time()))    # rows younger than a minute are left for the next time
j = job({"type": "pack_blocks", "min_age_hours": 1})
print("      compress history:", j.get("status"), str(j.get("summary"))[:300], flush=True)
all_same(" after compressing")

# ---- export of everything, deleted, imported again
j = job({"type": "export", "metrics": [f"{M}.array", f"{M}.mixed", f"{M}.locked", f"{M}.late"], "start": int(T0 * 1000) - 60 * HOUR, "end": int(time.time() * 1000) + HOUR})
files = [(f["name"], ask(0, "GET", f"/api/v1/jobs/{j['id']}/files/{quote(f['name'])}", None, 120)[:2]) for f in j["files"]]
say(j.get("status") in ("done", "completed", "succeeded") and all(c == 200 for _, (c, _) in files), f"export: {j.get('status')}, {[n for n, _ in files]}")
for m in sent:
    read(f"/api/v1/metric/{M}.{m}", method="DELETE", server=len(URLS) - 1)
until(lambda: (not any(any(x.values()) for m in sent for x in [stored(m)[0]]), "deleted: nothing comes back"))
locks = [x["metric"] for x in read("/api/v1/type-locks", method="GET")["locks"]]
say(f"{M}.locked" not in locks, "deleting the locked metric removed its lock")
for name, (_, data) in files:
    if name == "manifest.json":     # describes the export, holds no data
        continue
    j = job(data if isinstance(data, bytes) else json.dumps(data).encode(), f"/api/v1/jobs/import?file_name={quote(name)}", "application/octet-stream")
    print("      import:", name, j.get("status"), str(j.get("summary") or j.get("error"))[:200], flush=True)
all_same(" after export, delete and import")
code, out, _ = ask(0, "POST", "/api/v1/type-locks", {"metric": f"{M}.mixed", "type": "number"})
say(code == 409, f"a metric with data cannot be locked: {code}")
print("sent again:", dict(failed))
print("PASSED" if not bad else "FAILED")
sys.exit(bad > 0)
