#!/usr/bin/env python3
"""Two smaller checks of the "everything together" report on the website:
https://kairox-db.github.io/KairoX/benchmarks/everything-together/

  move   9,000 events and 399 alarm steps are exported from one KairoX and
         imported into another, twice. Both must hold the same afterwards.
  grpc   5,000 events are sent twice over gRPC. Each must be stored once, with
         all its details, and a key must not write to another stream.

Python 3.9+. Needs the Events add-on, and leaves events and an API key behind.

  python3 events_extra.py move --url http://server1:8080 --password PW1 \\
      --to http://server2:8080 --to-password PW2

  # gRPC: switch on [connectors] in kairox.toml first
  pip install grpcio-tools
  python3 -m grpc_tools.protoc -I proto/kairox/connector/v1 --python_out=. \\
      --grpc_python_out=. connector.proto
  python3 events_extra.py grpc --url http://server1:8080 --password PW1 --grpc server1:8090
"""
import argparse, base64, http.client, json, os, sys, time
from urllib.parse import urlsplit

A = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
A.add_argument("what", choices=["move", "grpc"])
A.add_argument("--url", default="http://127.0.0.1:8080")
A.add_argument("--password", default=os.environ.get("KAIROX_ADMIN_PASSWORD"))
A.add_argument("--to")
A.add_argument("--to-password")
A.add_argument("--grpc", default="127.0.0.1:8090")
A = A.parse_args()
STREAM = f"extra-{int(time.time()):x}"
failed = False


class KairoX:
    def __init__(self, url, password):
        self.at = urlsplit(url)
        self.auth = "Basic " + base64.b64encode(f"admin:{password}".encode()).decode()

    def ask(self, method, path, body=None):
        c = http.client.HTTPConnection(self.at.hostname, self.at.port or 80, timeout=60)
        raw = isinstance(body, (bytes, type(None)))
        c.request(method, path, body if raw else json.dumps(body), {
            "Authorization": self.auth, "Content-Type": "application/octet-stream" if raw else "application/json"})
        r = c.getresponse()
        data = r.read()
        c.close()
        if r.status >= 300:
            sys.exit(f"{method} {path}: {r.status} {data[:300]}")
        return data if "/files/" in path else json.loads(data)

    def events(self, stream):
        found, after = [], None
        while True:
            body = {"filter": {"streams": [stream]}, "limit": 10_000}
            page = self.ask("POST", "/api/v1/events/query", {**body, "after": after} if after else body)
            found += page["events"]
            after = page.get("next")
            if not after:
                return sorted(found, key=lambda e: e["id"])

    def open_alarms(self, stream):
        p = self.ask("POST", "/api/v1/alarms/active", {"filter": {"streams": [stream]}, "limit": 1000})
        return sorted(p["alarms"], key=lambda a: a["alarm"])

    def finished(self, job):
        while job["status"] in ("queued", "running"):
            time.sleep(0.5)
            job = self.ask("GET", f"/api/v1/jobs/{job['id']}")
        if job["status"] != "succeeded":
            sys.exit(f"job failed: {job}")
        return job


def say(ok, text):
    global failed
    failed |= not ok
    print("PASS " if ok else "FAIL ", text, flush=True)


def move():
    a, b, now = KairoX(A.url, A.password), KairoX(A.to, A.to_password), int(time.time() * 1e6)
    a.ask("POST", "/api/v1/events", [
        {"stream": STREAM, "time": now - i * 1000, "id": str(i), "message": f"m{i} é", "value": i / 4,
         "severity": i % 1000 + 1, "attributes": {"a": i}} for i in range(9000)])
    steps = ["raised", "acknowledged", "cleared"]
    a.ask("POST", "/api/v1/alarms", [
        {"stream": STREAM + "-alarms", "time": now - 90_000_000 + i * 1000 + j, "alarm": f"a{i}", "source": f"s{i}",
         "action": s, "severity": 500, "message": "hot"} for i in range(200) for j, s in enumerate(steps[:1 + i % 3])])
    time.sleep(2)
    job = a.finished(a.ask("POST", "/api/v1/jobs", {
        "type": "export", "events": [STREAM + "*"], "start": now // 1000 - 3_600_000, "end": now // 1000 + 1000}))
    name = next(f["name"] for f in job["files"] if f["name"].startswith("events"))
    data = a.ask("GET", f"/api/v1/jobs/{job['id']}/files/{name}")
    print(f"exported {job['summary']['events']:,} events and alarm steps, {len(data):,} bytes")
    for n in (1, 2):
        b.finished(b.ask("POST", f"/api/v1/jobs/import?file_name={name}", data))
        x, y = a.events(STREAM), b.events(STREAM)
        say(len(x) == 9000 and x == y, f"import {n}: {len(x):,} and {len(y):,} events, {'the same' if x == y else 'different'}")
        x, y = a.open_alarms(STREAM + "-alarms"), b.open_alarms(STREAM + "-alarms")
        say(bool(x) and x == y, f"import {n}: {len(x)} and {len(y)} open alarms, {'the same' if x == y else 'different'}")


def over_grpc():
    import grpc
    sys.path.insert(0, os.getcwd())
    import connector_pb2 as p, connector_pb2_grpc as g
    a, n, start = KairoX(A.url, A.password), 5000, int(time.time() * 1e6)
    key = a.ask("POST", "/api/v1/apikeys", {"name": STREAM, "permission": "write", "metrics": [f"event:{STREAM}"]})["secret"]
    api, auth = g.ConnectorStub(grpc.insecure_channel(A.grpc)), (("authorization", "Bearer " + key),)

    def event(i, stream=STREAM):
        return p.Event(stream=stream, time_us=start - i, id=f"e{i}", category="action", source=f"T{i % 7}",
                       severity=i % 1000 + 1, message=f"m {i}", user="asha", value=p.EventValue(double_value=i / 8),
                       attributes={"n": p.EventValue(long_value=i), "list": p.EventValue(json_value="[1,2]")})
    for _ in range(2):
        for b in range(0, n, 500):
            ack = api.WriteEvents(p.WriteEventsRequest(sequence=b, events=[event(i) for i in range(b, b + 500)]), metadata=auth)
            if ack.status != p.WriteAck.OK:
                sys.exit(f"not saved: {ack}")
    got = a.events(STREAM)
    by = {e["id"]: e for e in got}
    wrong = sum((e := by.get(f"e{i}")) is None or (e["value"], e["severity"], e["message"], e["user"], e["attributes"])
                != (i / 8, i % 1000 + 1, f"m {i}", "asha", {"n": i, "list": [1, 2]}) for i in range(n))
    say(len(got) == n and not wrong, f"gRPC: {n:,} events sent twice, {len(got):,} stored, {wrong} wrong")
    ack = api.WriteEvents(p.WriteEventsRequest(events=[event(1, "other")]), metadata=auth)
    say("no permission" in ack.message, f"gRPC: another stream is refused: {ack.message}")


move() if A.what == "move" else over_grpc()
sys.exit(failed)
