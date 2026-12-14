#!/usr/bin/env python3
"""Operational qualification (OQ): does an installed KairoX work as specified?

    python3 scripts/validation/oq.py --url https://historian-test:8080 \\
        --user oq-tester --password-env OQ_PASSWORD [--cacert ca.pem] | tee oq.txt

Run against a test or validation server with a user that is an
administrator (it writes, queries and deletes one metric named
`oq.<timestamp>`, and reads the audit log). One line per step:
`PASS|FAIL|SKIP <step>: detail`; exit 1 if a step failed. Step names
(`oq:...`) are the ones docs/validation/requirements.md refers to.
Standard library only.

If electronic signatures are required for deletes on the server, the
delete is signed with the same password (meaning Performed, reason
"OQ run"), and the step oq:signature checks the stored signature.
"""

import argparse
import base64
import json
import os
import ssl
import sys
import time
import urllib.error
import urllib.request

failed = False


def say(status, step, detail):
    global failed
    failed |= status == "FAIL"
    print(f"{status} {step}: {detail}", flush=True)


class Client:
    def __init__(self, url, user, password, cacert):
        self.url = url.rstrip("/")
        self.auth = "Basic " + base64.b64encode(f"{user}:{password}".encode()).decode() if user else None
        self.ctx = ssl.create_default_context(cafile=cacert) if cacert else None
        self.password = password

    def call(self, method, path, body=None, auth=True, headers=None):
        data = json.dumps(body).encode() if body is not None else None
        req = urllib.request.Request(self.url + path, data=data, method=method)
        if data is not None:
            req.add_header("Content-Type", "application/json")
        if auth and self.auth:
            req.add_header("Authorization", self.auth)
        for k, v in (headers or {}).items():
            req.add_header(k, v)
        try:
            with urllib.request.urlopen(req, timeout=30, context=self.ctx) as r:
                raw = r.read()
                return r.status, dict(r.headers), (json.loads(raw) if raw.strip() else None)
        except urllib.error.HTTPError as e:
            raw = e.read()
            try:
                body = json.loads(raw) if raw.strip() else None
            except ValueError:
                body = raw.decode(errors="replace")
            return e.code, dict(e.headers), body


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--url", required=True)
    ap.add_argument("--user", required=True)
    ap.add_argument("--password-env", default="OQ_PASSWORD", help="environment variable holding the password")
    ap.add_argument("--cacert")
    ap.add_argument("--expect-mode", default="authenticated", choices=["authenticated", "mixed", "passwordless"])
    a = ap.parse_args()
    password = os.environ.get(a.password_env)
    if not password:
        sys.exit(f"set the password in ${a.password_env}")
    c = Client(a.url, a.user, password, a.cacert)
    print(f"# KairoX OQ against {a.url} as {a.user} at {time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())}")

    s, _, v = c.call("GET", "/api/v1/version", auth=False)
    say("PASS" if s == 200 else "FAIL", "oq:version", v.get("version") if s == 200 else f"status {s}")

    s, _, _ = c.call("GET", "/api/v1/health/check", auth=False)
    say("PASS" if s == 204 else "FAIL", "oq:health", f"health check {s}")

    s, _, _ = c.call("GET", "/api/v1/metricnames", auth=False)
    if a.expect_mode == "authenticated":
        say("PASS" if s == 401 else "FAIL", "oq:auth-required", f"anonymous read answered {s} (expected 401)")
    else:
        say("SKIP", "oq:auth-required", f"access mode {a.expect_mode}: anonymous read answered {s}")
    s, _, _ = c.call("GET", "/api/v1/metricnames", headers={"Authorization": "Basic " + base64.b64encode(
        f"{a.user}:wrong-{time.time()}".encode()).decode()}, auth=False)
    say("PASS" if s == 401 else "FAIL", "oq:wrong-password", f"wrong password answered {s} (expected 401)")

    s, h, _ = c.call("GET", "/api/v1/version", auth=False)
    hl = {k.lower(): v for k, v in h.items()}
    want = {"x-frame-options": "DENY", "x-content-type-options": "nosniff"}
    bad = [k for k, v in want.items() if hl.get(k, "").lower() != v.lower()]
    if a.url.startswith("https") and "strict-transport-security" not in hl:
        bad.append("strict-transport-security")
    csp = hl.get("content-security-policy", "")
    if "default-src 'self'" not in csp or "frame-ancestors 'none'" not in csp:
        bad.append("content-security-policy")
    for k in ("referrer-policy", "permissions-policy"):
        if k not in hl:
            bad.append(k)
    say("FAIL" if bad else "PASS", "oq:headers", f"missing {bad}" if bad else "security headers present")

    s, _, st = c.call("GET", "/api/v1/auth/status")
    policy = (st or {}).get("policy", {})
    say("PASS" if s == 200 and st["principal"]["kind"] != "anonymous" else "FAIL", "oq:sign-in",
        f"signed in as {st['principal'] if s == 200 else s}; policy {policy}")

    metric = f"oq.{int(time.time())}"
    t0 = (int(time.time()) // 60 - 10) * 60_000
    pts = [[t0 + i * 10_000, i] for i in range(12)]  # two minutes, values 0..11
    s, _, b = c.call("POST", "/api/v1/datapoints", [{"name": metric, "tags": {"host": "oq"}, "datapoints": pts}])
    say("PASS" if s == 204 else "FAIL", "oq:ingest", f"wrote 12 points to {metric}: {s} {b or ''}")

    s, _, b = c.call("POST", "/api/v1/datapoints", [{"name": metric, "datapoints": [[t0, "x", "not-a-quality"]]}])
    say("PASS" if s == 400 else "FAIL", "oq:invalid", f"invalid write answered {s} (expected 400)")

    q = {"start_absolute": t0, "end_absolute": t0 + 120_000, "metrics": [{"name": metric}]}
    got = []
    for _ in range(20):
        s, _, b = c.call("POST", "/api/v1/datapoints/query", q)
        got = b["queries"][0]["results"][0]["values"] if s == 200 else []
        if len(got) == 12:
            break
        time.sleep(0.5)
    say("PASS" if got == pts else "FAIL", "oq:query", f"read back {len(got)} of 12 points" + ("" if got == pts else f": {got}"))

    q["metrics"][0]["aggregators"] = [{"name": "sum", "sampling": {"value": 1, "unit": "minutes"},
                                       "align_sampling": True, "align_start_time": True}]
    s, _, b = c.call("POST", "/api/v1/datapoints/query", q)
    vals = b["queries"][0]["results"][0]["values"] if s == 200 else None
    want = [[t0, sum(range(6))], [t0 + 60_000, sum(range(6, 12))]]
    say("PASS" if vals == want else "FAIL", "oq:aggregate", f"1-minute sums {vals} (expected {want})")

    s, _, _ = c.call("DELETE", "/api/v1/audit")
    s2, _, _ = c.call("PUT", "/api/v1/audit", {})
    say("PASS" if s in (404, 405) and s2 in (404, 405) else "FAIL", "oq:audit-immutable",
        f"DELETE answered {s}, PUT answered {s2} (no way to change the audit log)")

    signed = "deletes" in policy.get("signatures_required", [])
    headers = {}
    if signed:
        block = json.dumps({"password": password, "meaning": "Performed", "reason": "OQ run"})
        headers["X-KairoX-Signature"] = base64.urlsafe_b64encode(block.encode()).decode().rstrip("=")
        s, _, _ = c.call("DELETE", f"/api/v1/metric/{metric}")
        say("PASS" if s == 428 else "FAIL", "oq:signature-required", f"unsigned delete answered {s} (expected 428)")
    s, _, b = c.call("DELETE", f"/api/v1/metric/{metric}", headers=headers)
    say("PASS" if s == 204 else "FAIL", "oq:delete", f"delete {metric}: {s} {b or ''}")
    q["metrics"][0].pop("aggregators")
    s, _, b = c.call("POST", "/api/v1/datapoints/query", q)
    left = b["queries"][0]["results"][0]["values"] if s == 200 else None
    say("PASS" if left == [] else "FAIL", "oq:deleted", f"{len(left or [])} points left after delete")

    s, _, b = c.call("GET", "/api/v1/audit?action=metric.delete&limit=50")
    ev = next((e for e in (b or {}).get("events", []) if e.get("target") == metric), None)
    say("PASS" if ev else "FAIL", "oq:audit",
        f"audit event {ev['action']} by {ev['actor']} from {ev['source']} at {ev['time']}" if ev else f"no audit event ({s})")
    if signed:
        sig = (ev or {}).get("signature") or {}
        ok = sig.get("meaning") == "Performed" and sig.get("reason") == "OQ run" and sig.get("intact") is True
        say("PASS" if ok else "FAIL", "oq:signature", f"signature {sig.get('full_name')} ({sig.get('user')}) "
            f"{sig.get('meaning')}: {sig.get('reason')}, intact={sig.get('intact')}")
    else:
        say("SKIP", "oq:signature", "signatures for deletes are off on this server")

    print(f"# OQ {'FAILED' if failed else 'PASSED'}")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
