#!/usr/bin/env python3
"""Data types on two KairoX servers and a real Cassandra: arrays, metrics with several types, type locks.
data_types.py <new kairox binary> <older kairox binary> <cassandra container> [--speed <rounds>]
With --speed it compares the speed of the two versions instead of checking anything.
Starts everything but Cassandra itself (127.0.0.1:9042, data center "dc_write"). Prints one line per check."""
import atexit, base64, http.client, json, os, re, shutil, signal, subprocess, sys, tempfile, threading, time
from concurrent.futures import ThreadPoolExecutor
NEW, OLD, BOX = (os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2]), sys.argv[3])
BASE, RUN, PW = tempfile.mkdtemp(prefix="kairox-types-"), f"types{int(time.time())}", "a-test-password"
PORTS, procs, failed = ((18081, 19081), (18082, 19082)), [None, None], []
ADMIN = {"Authorization": "Basic " + base64.b64encode(f"admin:{PW}".encode()).decode()}


def call(i, method, path, body=None, headers={}):
    try:
        c = http.client.HTTPConnection("127.0.0.1", PORTS[i][0], timeout=60)
        c.request(method, path, None if body is None else json.dumps(body), {"Content-Type": "application/json", **headers})
        r = c.getresponse()
        t = r.read()
        return r.status, (json.loads(t) if t[:1] in (b"{", b"[") else t.decode())
    except OSError as e:
        return 0, str(e)


def start(i, binary):
    d, (h, r) = f"{BASE}/n{i + 1}", PORTS[i]
    os.makedirs(d, exist_ok=True)
    with open(f"{d}/kairox.toml", "w") as f:
        f.write(f"""[node]
data_dir = "{d}/data"
[http]
listen = "127.0.0.1:{h}"
[storage]
backend = "cassandra"
[storage.cassandra]
contact_points = ["127.0.0.1:9042"]
keyspace = "{RUN}"
security_keyspace = "{RUN}_sec"
[cluster]
enabled = true
node_id = "n{i + 1}"
secret = "a-lab-secret-of-enough-length"
rpc_listen = "127.0.0.1:{r}"
http_advertise = "127.0.0.1:{h}"
gossip_interval_ms = 200
dead_after_ms = 2000
discovery = {{ method = "seeds", seeds = ["127.0.0.1:{PORTS[1 - i][1]}"] }}
""")
    env = {**os.environ, "KAIROX_CONFIG": f"{d}/kairox.toml", "KAIROX_ACCESS_MODE": "passwordless"}
    procs[i] = subprocess.Popen([binary], env=env, stdout=open(f"{d}/log", "ab"), stderr=subprocess.STDOUT)


def end():
    [p.kill() for p in procs if p and p.poll() is None]


atexit.register(end)


def ready(i):
    for _ in range(240):
        if call(i, "GET", "/api/v1/version")[0] == 200:
            return
        time.sleep(0.25)
    sys.exit(f"server {i + 1} did not start, see {BASE}/n{i + 1}/log")


def stop(i, sig=signal.SIGTERM):
    procs[i].send_signal(sig)
    procs[i].wait(60)


def both(binary):
    start(0, binary), ready(0), start(1, binary), ready(1)
    time.sleep(3)


def check(what, ok, seen=""):
    print(("ok    " if ok else "FAILED"), what, "" if ok else f"-- {seen}", flush=True)
    if not ok:
        failed.append(what)


def write(i, metric, points):
    return call(i, "POST", "/api/v1/datapoints", [{"name": metric, "tags": {"h": "a"}, "datapoints": points}])


def read(i, metric, agg=None):
    m = {"name": metric}
    if agg:
        m["aggregators"] = [{"name": agg, "align_start_time": True, "sampling": {"value": 1, "unit": "days"}}]
    r = call(i, "POST", "/api/v1/datapoints/query", {"start_absolute": 0, "end_absolute": 86399999, "metrics": [m]})[1]
    return [x["values"] for x in r["queries"][0]["results"]]


def lock(i, metric, type_="number"):
    return call(i, "POST", "/api/v1/type-locks", {"metric": metric, "type": type_}, ADMIN)


def speed(rounds):
    """The versions take turns, so that a slow moment of the machine hits both. Prints the fastest time of each."""
    global BASE, RUN
    first, t = RUN, int(time.time() - 5 * 86400) // 3600 * 3600000
    known = [[{"name": f"sp.{k * 50 + j}", "tags": {"s": "1"}, "datapoints": [[t + (b * 20 + i) * 1000, round(20 + ((b * 20 + i) * 7 % 97) / 10 + .05, 2)] for i in range(20)]}
              for j in range(50)] for b in range(50) for k in range(20)]
    query = {"start_absolute": t, "end_absolute": t + 86400000, "metrics": [
        {"name": f"sp.{i}", "aggregators": [{"name": "avg", "sampling": {"value": 1, "unit": "hours"}}]} for i in range(1000)]}
    best = {}

    def timed(version, what, bodies, path="/api/v1/datapoints"):
        t0 = time.time()
        with ThreadPoolExecutor(4) as ex:
            assert all(200 <= x[0] < 300 for x in ex.map(lambda b: call(0, "POST", path, b), bodies))
        best[version, what] = min(best.get((version, what), 1e9), time.time() - t0)

    for n in range(rounds):
        for version, binary in (("before", OLD), ("after", NEW))[:: 1 if n % 2 == 0 else -1]:
            RUN, BASE = f"{first}{version}{n}", tempfile.mkdtemp(prefix="kairox-types-")
            both(binary)
            timed("", "", known)      # from here on the metrics are known
            for _ in range(4):
                timed(version, "write 1,000,000 numbers", known)
            for i in range(2):
                fresh = [[{"name": f"new.{i}.{k * 100 + j}", "tags": {"s": "1"}, "datapoints": [[t, 1.5]]} for j in range(100)] for k in range(500)]
                timed(version, "first write to 50,000 metrics", fresh)
            time.sleep(12)
            for _ in range(15):
                timed(version, "hourly average of 1,000 metrics", [query], "/api/v1/datapoints/query")
            stop(0), stop(1), shutil.rmtree(BASE)
    for what in ("write 1,000,000 numbers", "first write to 50,000 metrics", "hourly average of 1,000 metrics"):
        print(f"{what:34} before {best['before', what]:.2f} s   after {best['after', what]:.2f} s")


if "--speed" in sys.argv:
    speed(int(sys.argv[-1]))
    sys.exit()

MIX = [[1, 10], [2, "ERROR"], [3, 11]]
# ---- written by the older version, read by the new one
both(OLD)
write(0, "old.mix", MIX), write(0, "old.text", [[1, "ON"], [2, "OFF"]]), write(0, "old.bool", [[1, True], [2, False]])
time.sleep(3)
before = {(m, a): read(1, m, a) for m in ("old.text", "old.bool") for a in ("count", "first", "last", "avg")}
stop(0), stop(1)
both(NEW)
log = re.sub(r"\x1b\[[0-9;]*m", "", open(f"{BASE}/n1/log").read())
token = re.findall(r"setup_token=(\S+)", log)[-1]      # a new one is made at each start
code = call(0, "POST", "/api/v1/auth/setup", {"token": token, "password": PW})
if code[0] not in (200, 204):
    sys.exit(f"admin password: {code}")
time.sleep(1)
after = {(m, a): read(1, m, a) for m, a in before}
check("metrics with one type answer as in the older version", after == before, (before, after))
for m, note in (("old.mix", "data of the older version"), ("new.mix", "new data")):
    if m == "new.mix":
        write(1, m, MIX)
    got = {a: read(0, m, a) for a in ("avg", "sum", "count", "last", None)}
    want = {"avg": [[[0, 10.5]]], "sum": [[[0, 21.0]]], "count": [[[0, 2]], [[0, 1]]], "last": [[[0, 11]], [[0, "ERROR"]]],
            None: [[[1, 10], [3, 11]], [[2, "ERROR"]]]}
    check(f"10, ERROR and 11 in one metric ({note})", got == want, got)

# ---- arrays
wave = [round((i * 37 % 1000) / 7, 3) for i in range(65536)]
check("an array of 65,536 numbers is accepted", write(0, "wave", [[1, wave], [2, [1, 2, 3]], [3, [0.5, 1]]])[0] == 204)
time.sleep(3)
check("arrays come back unchanged from the other server", read(1, "wave") == [[[1, wave], [2, [1, 2, 3]], [3, [0.5, 1.0]]]])
check("arrays take part in no aggregator", read(1, "wave", "count") == [[]], read(1, "wave", "count"))
for bad in ([], [[1, 2], [3, 4]], [1, "2"], [1] * 65537):
    check(f"refused: {json.dumps(bad)[:20]}", write(0, "wave", [[9, bad]])[0] == 400)

# ---- corrections: one value per time
write(0, "fix", [[1, 21], [2, 999]]), time.sleep(2), write(1, "fix", [[2, "SENSOR FAULT"]]), time.sleep(2)
check("999 replaced by a text leaves the average", read(0, "fix", "avg") == [[[0, 21.0]]], read(0, "fix", "avg"))

# ---- the lock
check("lock a new metric", lock(0, "energy")[0] == 200)
r = write(1, "energy", [[1, 10], [2, "ERROR"], [3, 10.5]])
check("the other server refuses a text at once", r[0] == 400 and '"ERROR" at 2' in str(r[1]), r)
time.sleep(2)
check("the good values of that request are saved", read(0, "energy") == [[[1, 10], [3, 10.5]]], read(0, "energy"))
r = lock(0, "old.mix")
check("a metric with data cannot be locked", r[0] == 409, r)

# ---- a text is written on one server while the other sets the lock
wrong, locked, refused = [], 0, 0
for n in range(100):
    m = f"race.{n}"
    with ThreadPoolExecutor(2) as ex:
        a = ex.submit(lock, 0, m)
        b = ex.submit(lambda: (time.sleep(n % 25 / 1000), write(1, m, [[1, "TEXT"]]))[1])
        l, w = a.result()[0], b.result()[0]
    locked, refused = locked + (l == 200), refused + (w == 400)
    if (l, w) not in ((200, 400), (409, 204)):
        wrong.append((m, l, w))
check(f"100 races between a lock and a text: exactly one wins (lock {locked}, text {100 - refused})", not wrong, wrong[:5])

# ---- restart while Cassandra is away
subprocess.run(["docker", "stop", BOX], capture_output=True)
stop(1, signal.SIGKILL), start(1, NEW)
t0 = time.time()
up = False
while time.time() - t0 < 60 and not up:
    up = call(1, "GET", "/api/v1/version")[0] == 200
    time.sleep(0.5)
if up:
    r = write(1, "energy", [[4, "ERROR"], [5, 12]])
    check("Cassandra away, server restarted: the lock still holds", r[0] == 400 and "were saved" in str(r[1]), r)
    t = time.time()
    r = write(1, "while.away", [[1, "x"]])
    check(f"Cassandra away: a new metric is accepted ({time.time() - t:.1f} s)", r[0] == 204, r)
else:
    print("note   the server does not start without Cassandra; locks cannot be bypassed that way")
r = write(0, "energy", [[6, "ERROR"]])
check("Cassandra away, server not restarted: the lock still holds", r[0] == 400, r)
r = lock(0, "away.lock")
check("Cassandra away: a new lock is refused, not half set", r[0] == 503, r)
subprocess.run(["docker", "start", BOX], capture_output=True)
for _ in range(120):
    if call(0, "GET", "/api/v1/type-locks")[0] == 200 and call(1, "GET", "/api/v1/type-locks")[0] == 200:
        break
    time.sleep(1)
time.sleep(5)

# ---- deleting
check("deleting the metric", call(1, "DELETE", "/api/v1/metric/energy")[0] == 204)
left = [l["metric"] for l in call(0, "GET", "/api/v1/type-locks")[1]["locks"]]
check("removes its lock on both servers", "energy" not in left and write(0, "energy", [[1, "x"]])[0] == 204, left[:5])
stop(0), stop(1)
print(f"\n{len(failed)} failed" if failed else "\nall checks passed")
if failed:
    sys.exit(f"logs in {BASE}")
shutil.rmtree(BASE)
