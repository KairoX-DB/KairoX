#!/usr/bin/env python3
"""Multi-server cluster tests (docs/testing/cluster-test-plan.md).

Test tool only. Drives KairoX nodes on real servers over SSH, writes load with
kairox-loadgen, and checks /api/v1/cluster on every node. See README.md.

Bundle mode: test the servers as installed by the bundle (deploy/bundle, one
kairox and one cassandra container per server, already in one cluster);
failures are `docker kill` / `docker start` of those containers:

    python3 tools/cluster-test/run.py --servers 10.0.0.11,10.0.0.12,10.0.0.13 \
        --ssh-key ~/.ssh/id_ed25519 phase4

Own-process mode (the build copied to the servers and started by this tool):

    python tools/cluster-test/run.py hosts.json setup        # copy build, write configs
    python tools/cluster-test/run.py hosts.json T1 T2 ...    # run tests
    python tools/cluster-test/run.py hosts.json all
    python tools/cluster-test/run.py hosts.json teardown

hosts.json:
    {
      "ssh_key": "~/.ssh/iotfi_do.pem",
      "user": "biswa",
      "cassandra": "172.16.0.11:9042",
      "build": "/mnt/ssd/kairox-target-a/release",   # on the first host
      "admin_password_file": "~/.kairox-cluster-test-admin",
      "nodes": [{"name": "kx1", "host": "172.16.0.11"}, ...]
    }

Several nodes may share a host (a rehearsal on one server): give each its
own "dir", "http" and "rpc" ports.

The cluster secret and the admin password are generated, kept in files on
this machine, and never printed.
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import re
import secrets
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

DIR = "kx-cluster-test"
HTTP, RPC = 8180, 8191
KEYSPACE = "kx_cluster_test"
# Written by deploy/bundle/install.sh (root only): admin_password=, api_key=.
CREDENTIALS = "/etc/kairox/credentials.txt"


def d(n: dict) -> str:
    return n.get("dir", DIR)


def http_port(n: dict) -> int:
    return n.get("http", HTTP)


def rpc_port(n: dict) -> int:
    return n.get("rpc", RPC)


class Env:
    """The servers under test. `bundle` is true for servers installed with
    the bundle (containers), false when this tool runs its own processes."""

    def __init__(self, cfg: dict, bundle: bool = False):
        self.cfg = cfg
        self.bundle = bundle
        self.key = os.path.expanduser(self.cfg["ssh_key"])
        self.user = self.cfg["user"]
        self.nodes = self.cfg["nodes"]
        self.first = self.nodes[0]["host"]
        self.sudo = "" if self.user == "root" else "sudo -n "
        self.project = self.cfg.get("project", "kairox")
        # Copies of every point in the test keyspace (--rf).
        self.rf = int(self.cfg.get("rf", 2))
        # Longest drain of the write-ahead logs after T13's load (--max-drain).
        self.max_drain = float(self.cfg.get("max_drain", 900))
        state = Path(os.path.expanduser(self.cfg.get("state_dir", "~/.kairox-cluster-test")))
        state.mkdir(parents=True, exist_ok=True)
        self.secret = "" if bundle else self._keep(state / "secret", lambda: secrets.token_urlsafe(24))
        self.password = self.cfg.get("password") or ("" if bundle else self._keep(state / "admin", lambda: secrets.token_urlsafe(18)))

    @classmethod
    def from_file(cls, path: str) -> "Env":
        return cls(json.loads(Path(path).read_text()))

    @staticmethod
    def _keep(p: Path, make) -> str:
        if not p.exists():
            p.write_text(make())
            p.chmod(0o600)
        return p.read_text().strip()

    def ssh(self, host: str, cmd: str, check=True, timeout=600, stdin: str | None = None) -> str:
        r = subprocess.run(
            ["ssh", "-i", self.key, "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=accept-new",
             f"{self.user}@{host}", cmd],
            capture_output=True, timeout=timeout,
            # Bytes, not text: on Windows text mode would send CRLF line endings.
            input=None if stdin is None else stdin.replace("\r\n", "\n").encode(),
        )
        out, err = r.stdout.decode(errors="replace"), r.stderr.decode(errors="replace")
        if check and r.returncode != 0:
            raise RuntimeError(f"{host}: {cmd[:80]}: {err.strip()[-400:]}")
        return out

    def url(self, n: dict, path: str) -> str:
        return f"http://{n['host']}:{http_port(n)}{path}"

    def get(self, n: dict, path: str, admin=True, timeout=5):
        req = urllib.request.Request(self.url(n, path))
        if admin:
            req.add_header("authorization", basic(self.password))
        with urllib.request.urlopen(req, timeout=timeout) as r:
            body = r.read()
            return json.loads(body) if body and path != "/metrics" else body.decode()


def basic(password: str, user: str = "admin") -> str:
    return "Basic " + base64.b64encode(f"{user}:{password}".encode()).decode()


def config(env: Env, n: dict, role="all", secret=None, tls=True) -> str:
    seeds = ", ".join(f'"{m["host"]}:{rpc_port(m)}"' for m in env.nodes[:2])
    home = f"/home/{env.user}/{d(n)}"
    t = f"""[node]
role = "{role}"
data_dir = "{data_dir(env, n)}"
[http]
listen = "0.0.0.0:{http_port(n)}"
{ui_line(env)}[storage]
backend = "cassandra"
[storage.cassandra]
contact_points = {json.dumps(contacts(env))}
keyspace = "{KEYSPACE}"
security_keyspace = "{KEYSPACE}_sec"
{replication(env)}[cluster]
enabled = true
node_id = "{n['name']}"
secret = "{secret or env.secret}"
rpc_listen = "0.0.0.0:{rpc_port(n)}"
rpc_advertise = "{n['host']}:{rpc_port(n)}"
http_advertise = "{n['host']}:{http_port(n)}"
discovery = {{ method = "seeds", seeds = [{seeds}] }}
"""
    if tls:
        t += f"""[cluster.tls]
ca_file = "/home/{env.user}/{DIR}/tls/ca.pem"
cert_file = "/home/{env.user}/{DIR}/tls/node.pem"
key_file = "/home/{env.user}/{DIR}/tls/node.key"

"""
    return t


def contacts(env: Env) -> list[str]:
    """`cassandra` in the server file: one "host:port" or a list of them."""
    c = env.cfg["cassandra"]
    return [c] if isinstance(c, str) else list(c)


def replication(env: Env) -> str:
    """`replication` in the server file, e.g. {"dc_write": 3}; otherwise
    --rf copies in the write datacenter (`datacenter`, default dc_write)."""
    r = env.cfg.get("replication") or {env.cfg.get("datacenter", "dc_write"): env.rf}
    return "" if not r else "replication = { " + ", ".join(f"{k} = {v}" for k, v in r.items()) + " }\n"


def ui_line(env: Env) -> str:
    """Optional `ui_dir` in the server file: serve the web UI from there."""
    u = env.cfg.get("ui_dir")
    return f'ui_dir = "{u}"\n' if u else ""


def log_path(env: Env, n: dict) -> str:
    """The server's log: next to its data on `data_root` when that is set."""
    root = env.cfg.get("data_root")
    return f"{root}/{d(n)}.log" if root else f"~/{d(n)}/kairox.log"


def data_dir(env: Env, n: dict) -> str:
    """`data_root` in the server file (e.g. "/mnt/ssd/kx") keeps the
    write-ahead log off a small root disk; default next to the config."""
    root = env.cfg.get("data_root")
    return f"{root}/{d(n)}" if root else f"/home/{env.user}/{d(n)}/data"


def write_config(env: Env, n: dict, **kw):
    text = config(env, n, **kw).replace("'", "'\\''")
    env.ssh(n["host"], f"sudo mkdir -p {data_dir(env, n)} && sudo chown {env.user} {data_dir(env, n)} $(dirname {data_dir(env, n)})")
    env.ssh(n["host"], f"mkdir -p ~/{d(n)}/data && printf '%s' '{text}' > ~/{d(n)}/kairox.toml && chmod 600 ~/{d(n)}/kairox.toml")


def docker_cmd(sudo: str, project: str, service: str, action: str) -> str:
    """Shell command running `docker <action>` on the bundle's container of `service`."""
    find = (f"{sudo}docker ps -aq --filter label=com.docker.compose.project={project} "
            f"--filter label=com.docker.compose.service={service} | head -n1")
    return f'c=$({find}); [ -n "$c" ] || {{ echo "no {service} container" >&2; exit 1; }}; {sudo}docker {action} "$c" >/dev/null'


def docker(env: Env, n: dict, service: str, action: str, check=True):
    env.ssh(n["host"], docker_cmd(env.sudo, env.project, service, action), check=check, timeout=300)


def start(env: Env, n: dict):
    if env.bundle:
        return docker(env, n, "kairox", "start")
    env.ssh(n["host"], f"cd ~/{d(n)} && (nohup ~/{DIR}/kairox --config /home/{env.user}/{d(n)}/kairox.toml >> {log_path(env, n)} 2>&1 &) ; sleep 0.5")


def stop(env: Env, n: dict, signal="TERM"):
    if env.bundle:
        return docker(env, n, "kairox", "kill" if signal == "KILL" else "stop", check=False)
    env.ssh(n["host"], f"pkill -{signal} -f -- '[k]airox --config /home/{env.user}/{d(n)}/kairox.toml$' ; sleep 1", check=False)


def view(env: Env, n: dict):
    try:
        return env.get(n, "/api/v1/cluster")
    except Exception:
        return None


def wait(desc: str, cond, timeout: float, every=0.5) -> float:
    t0 = time.time()
    while time.time() - t0 < timeout:
        if cond():
            return time.time() - t0
        time.sleep(every)
    raise AssertionError(f"timed out after {timeout:.0f} s: {desc}")


def agree(env: Env, live: list[dict]) -> bool:
    """Every live node sees exactly the live set as alive, with the same shard owners."""
    names = sorted(m["name"] for m in live)
    seen = []
    for n in live:
        v = view(env, n)
        if not v:
            return False
        # A leaving node is still heard from until it stops, but owns nothing.
        alive = sorted(m["id"] for m in v["members"] if m["alive"] and not m["leaving"])
        if alive != names:
            return False
        seen.append((tuple(v["owners"]), tuple(v["shards"])))
    return len(set(seen)) == 1


def leaders(env: Env, live: list[dict]) -> list[str]:
    out = set()
    for n in live:
        v = view(env, n)
        if v:
            out |= {m["id"] for m in v["members"] if m["alive"] and m["stats"]["leader"]}
    return sorted(out)


def loadgen(env: Env, targets: list[dict], prefix: str, rate: int, secs: int, verify_wait: int = 120) -> list[subprocess.Popen]:
    """One verifying loadgen per target node, run on the first host."""
    procs = []
    per = max(1, rate // len(targets))
    for n in targets:
        cmd = (f"{loadgen_env(env)}~/{DIR}/kairox-loadgen --url {env.url(n, '')} --series 2000 --rate {per} --duration {secs} "
               f"--prefix {prefix}_{safe(n['name'])} --verify --verify-wait {verify_wait}")
        # Keep the output on the host too, so a timeout here never loses the counts.
        log = f"~/{DIR}/{prefix}_{safe(n['name'])}.log"
        cmd = f"{cmd} > {log} 2>&1; rc=$?; cat {log}; exit $rc"
        procs.append(subprocess.Popen(
            ["ssh", "-i", env.key, "-o", "BatchMode=yes", f"{env.user}@{env.first}", cmd],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True))
    return procs


def loadgen_env(env: Env) -> str:
    """Bundle servers may need an API key for writes: the installer's, read on
    the server (never printed)."""
    if not env.bundle:
        return ""
    return f"KAIROX_API_KEY=$({env.sudo}sed -n 's/^api_key=//p' {CREDENTIALS} 2>/dev/null | tail -n1) "


def finish(procs: list[subprocess.Popen], timeout: int = 900) -> list[str]:
    out = []
    for p in procs:
        text, _ = p.communicate(timeout=timeout)
        note("loadgen output:\n" + text[-4000:])
        if p.returncode != 0:
            raise AssertionError(f"loadgen failed (lost or doubled points?):\n{text[-1500:]}")
        out.append(text.strip().splitlines()[-1] if text.strip() else "")
    return out


def counter(env: Env, n: dict, name: str) -> float:
    for line in env.get(n, "/metrics", admin=False).splitlines():
        if line.startswith(name + " "):
            return float(line.split()[1])
    return 0.0


# ------------------------------------------------------------------ tests

def t1(env: Env):
    """Bootstrap: start one by one; all agree; even spread; one leader."""
    for n in env.nodes:
        start(env, n)
        time.sleep(10)
    t = wait("all nodes agree", lambda: agree(env, env.nodes), 30)
    v = view(env, env.nodes[0])
    share = [m["shards"] / 4096 for m in v["members"]]
    even = 1 / len(env.nodes)
    assert all(abs(s - even) < 0.03 for s in share), f"uneven spread {share}"
    wait("one leader", lambda: len(leaders(env, env.nodes)) == 1, 20)
    return f"converged {t:.1f} s after the last start; spread {[round(s, 3) for s in share]}"


def t2(env: Env):
    """Join under load."""
    *base, last = env.nodes
    stop(env, last)
    wait("others drop the last node", lambda: agree(env, base), 30)
    before = view(env, base[0])
    procs = loadgen(env, base, "t2", 50_000, 90)
    time.sleep(20)
    start(env, last)
    t = wait("join converges", lambda: agree(env, env.nodes), 30)
    after = view(env, base[0])
    moved = sum(1 for a, b in zip(before["shards"], after["shards"])
                if before["owners"][a] != after["owners"][b])
    finish(procs)
    assert moved < 4096 / len(env.nodes) * 1.15, f"{moved} shards moved"
    return f"converged {t:.1f} s; {moved} shards moved"


def t3(env: Env):
    """Graceful leave under load: no fallback points."""
    *rest, last = env.nodes
    fb = sum(counter(env, n, "kairox_cluster_fallback_points_total") for n in rest)
    procs = loadgen(env, rest, "t3", 50_000, 60)
    time.sleep(15)
    stop(env, last, "TERM")
    t = wait("leave converges", lambda: agree(env, rest), 10)
    finish(procs)
    fb2 = sum(counter(env, n, "kairox_cluster_fallback_points_total") for n in rest)
    start(env, last)
    wait("rejoin", lambda: agree(env, env.nodes), 30)
    assert fb2 == fb, f"{fb2 - fb} fallback points on a graceful leave"
    return f"shards moved in {t:.1f} s"


def t4_t5(env: Env):
    """Crash and return."""
    victim = env.nodes[2]
    rest = [n for n in env.nodes if n is not victim]
    gen = next(m["generation"] for m in view(env, rest[0])["members"] if m["id"] == victim["name"])
    procs = loadgen(env, rest, "t4", 50_000, 90)
    time.sleep(15)
    stop(env, victim, "KILL")
    t = wait("crash detected", lambda: agree(env, rest), 20)
    time.sleep(10)
    start(env, victim)
    t2 = wait("return converges", lambda: agree(env, env.nodes), 30)
    finish(procs)
    members = view(env, rest[0])["members"]
    entries = [m for m in members if m["id"] == victim["name"]]
    assert len(entries) == 1 and entries[0]["generation"] > gen, entries
    return f"down after {t:.1f} s; back in {t2:.1f} s"


def t6(env: Env):
    """Leader handoff."""
    wait("a leader", lambda: len(leaders(env, env.nodes)) == 1, 20)
    lead = leaders(env, env.nodes)[0]
    node = next(n for n in env.nodes if n["name"] == lead)
    rest = [n for n in env.nodes if n is not node]
    stop(env, node, "KILL")
    t = wait("new leader", lambda: len(leaders(env, rest)) == 1 and leaders(env, rest)[0] != lead, 30)
    start(env, node)
    wait("rejoin", lambda: agree(env, env.nodes), 30)
    assert len(leaders(env, env.nodes)) == 1
    return f"{lead} killed; new leader after {t:.1f} s"


def t8(env: Env):
    """A node with a wrong secret is refused."""
    n = dict(env.nodes[-1])
    stop(env, n)
    rejected = sum(counter(env, m, "kairox_cluster_rejected_calls_total") for m in env.nodes[:-1])
    write_config(env, n, secret="wrong-secret-" + secrets.token_hex(8))
    start(env, n)
    time.sleep(10)
    names = sorted(m["id"] for m in view(env, env.nodes[0])["members"] if m["alive"])
    after = sum(counter(env, m, "kairox_cluster_rejected_calls_total") for m in env.nodes[:-1])
    stop(env, n)
    write_config(env, n)
    start(env, n)
    wait("rejoin", lambda: agree(env, env.nodes), 30)
    assert n["name"] not in names and after > rejected, (names, rejected, after)
    return f"refused; {after - rejected:.0f} calls rejected"


def t13(env: Env):
    """Gate: 280k points/s for 30 min, one KairoX killed at minute 10 and
    started again when the load ends; the ledger (every accepted point
    stored once) checked by loadgen --verify, and the drain (time from the
    end of the load until every write-ahead backlog is 0) at most
    --max-drain. The loadgens run on the server detached from SSH, and the
    kill and restart follow the time elapsed on the server since they
    started, so a dropped SSH session changes nothing. KX_GATE_SECS
    shortens it and KX_GATE_RATE lowers it on small test machines;
    KX_GATE_MIN is the share of the rate that must be reached."""
    secs = int(os.environ.get("KX_GATE_SECS", "1800"))
    rate = int(os.environ.get("KX_GATE_RATE", "280000"))
    floor = float(os.environ.get("KX_GATE_MIN", "0.95"))
    victim = env.nodes[-1]
    kill_at = secs // 3
    runs = loadgen_detached(env, env.nodes[:-1], "gate", rate, secs, verify_wait=900)
    note(f"loadgens started on {env.first} at server time {runs['t0']:.1f}: {[r['log'] for r in runs['runs']]}")
    st = {"killed": False, "restarted": False, "drain": None, "done": False}
    deadline = secs + 900 + env.max_drain + 600
    el = 0.0
    try:
        while True:
            try:
                el = server_elapsed(env, runs["t0"])
            except Exception as e:  # a dropped SSH call: try again
                note(f"server clock: {e}")
                time.sleep(5)
                continue
            for action in gate_step(st, el, secs, kill_at, env.max_drain):
                if action == "kill":
                    stop(env, victim, "KILL")
                    st["killed"] = True
                    note(f"killed {victim['name']} at {el:.0f} s")
                elif action == "restart":
                    start(env, victim)
                    st["restarted"] = True
                    note(f"started {victim['name']} again at {el:.0f} s (load over)")
                elif action == "drain?":
                    b = backlogs(env)
                    if b is not None and not any(b.values()):
                        st["drain"] = max(0.0, el - secs)
                        note(f"write-ahead logs drained {st['drain']:.0f} s after the load: {b}")
                elif action == "done?":
                    st["done"] = all(rc is not None for rc in loadgen_codes(env, runs))
            if st["done"] and (st["drain"] is not None or el - secs > env.max_drain + 60):
                break
            if el > deadline:
                raise AssertionError(f"T13 still running after {el:.0f} s; loadgen logs on {env.first}: "
                                     f"{[r['log'] for r in runs['runs']]}")
            time.sleep(5)
    finally:
        if st["killed"] and not st["restarted"]:
            start(env, victim)
    rows = loadgen_rows(env, runs)
    accepted = sum(num(r.get("points accepted")) for r in rows)
    elapsed = max([num(r.get("elapsed")) for r in rows] + [1.0])
    achieved = accepted / elapsed
    drain = st["drain"]
    RESULTS["T13"] = {"rate": rate, "secs": secs, "rf": env.rf, "accepted": accepted, "points_per_s": round(achieved),
                      "killed": victim["name"], "killed_at_s": kill_at, "drain_s": drain,
                      "max_drain_s": env.max_drain, "load": rows}
    drained = f"drained in {drain:.0f} s" if drain is not None else f"not drained within {env.max_drain + 60:.0f} s"
    msg = (f"{accepted:.0f} points in {elapsed:.0f} s = {achieved:,.0f}/s (target {rate:,}, rf {env.rf}); "
           f"{victim['name']} killed at {kill_at} s, back at {secs} s; {drained} (max {env.max_drain:.0f} s); "
           f"latency {[r.get('latency', '?') for r in rows]}")
    assert verified(rows), f"ledger mismatch: {msg}; {rows}"
    assert achieved >= floor * rate, f"too slow: {msg}"
    assert drain is not None and drain <= env.max_drain, f"drain too slow: {msg}"
    return msg + "; ledger verified"


def gate_step(st: dict, el: float, secs: int, kill_at: int, max_drain: float) -> list[str]:
    """What T13 does at `el` seconds of server time since the load started."""
    out = []
    if not st["killed"] and el >= kill_at:
        out.append("kill")
    if (st["killed"] or "kill" in out) and not st["restarted"] and el >= secs:
        out.append("restart")
    if (st["restarted"] or "restart" in out) and st["drain"] is None and el - secs <= max_drain + 60:
        out.append("drain?")
    if el >= secs and not st["done"]:
        out.append("done?")
    return out


def launcher(env: Env, n: dict, prefix: str, per: int, secs: int, verify_wait: int) -> tuple[str, str]:
    """(file stem on the first host, shell script) of one detached loadgen."""
    base = f"$HOME/{DIR}/{prefix}_{safe(n['name'])}"
    script = ("#!/bin/sh\n"
              f"{loadgen_env(env)}$HOME/{DIR}/kairox-loadgen --url {env.url(n, '')} --series 2000 "
              f"--rate {per} --duration {secs} --prefix {prefix}_{safe(n['name'])} --verify --verify-wait {verify_wait} "
              f"> {base}.log 2>&1\n"
              f"echo $? > {base}.rc.tmp && mv {base}.rc.tmp {base}.rc\n")
    return base, script


def loadgen_detached(env: Env, targets: list[dict], prefix: str, rate: int, secs: int, verify_wait: int) -> dict:
    """One verifying loadgen per target, started on the first host under
    setsid/nohup (output, pid and exit code in files), so they outlive the
    SSH session. Returns the server time they started at and the files."""
    per = max(1, rate // len(targets))
    runs, launch = [], []
    for n in targets:
        base, script = launcher(env, n, prefix, per, secs, verify_wait)
        env.ssh(env.first, f"cat > {base}.sh && chmod 700 {base}.sh && rm -f {base}.rc {base}.log", stdin=script, timeout=60)
        launch.append(f"setsid nohup sh {base}.sh >/dev/null 2>&1 < /dev/null & echo $! > {base}.pid")
        runs.append({"name": n["name"], "log": f"{base}.log", "rc": f"{base}.rc", "pid": f"{base}.pid"})
    out = env.ssh(env.first, "date +%s.%N; " + "; ".join(launch), timeout=60)
    return {"t0": float(out.split()[0]), "runs": runs}


def server_elapsed(env: Env, t0: float) -> float:
    return float(env.ssh(env.first, "date +%s.%N", timeout=30).split()[0]) - t0


def loadgen_codes(env: Env, runs: dict) -> list:
    """Exit code of each detached loadgen, None while it runs."""
    try:
        out = env.ssh(env.first, "; ".join(f"cat {r['rc']} 2>/dev/null || echo -" for r in runs["runs"]), timeout=30)
    except Exception as e:
        note(f"loadgen status: {e}")
        return [None] * len(runs["runs"])
    return [None if x == "-" else int(x) for x in out.split()]


def loadgen_rows(env: Env, runs: dict) -> list[dict]:
    rows = []
    for r in runs["runs"]:
        text = env.ssh(env.first, f"tail -c 20000 {r['log']}", check=False, timeout=60)
        rc = loadgen_codes(env, {"runs": [r]})[0]
        rows.append(parse_summary(text, rc))
    return rows


def backlogs(env: Env) -> dict | None:
    """Each server's write-ahead backlog as it reports it; None while one does not answer."""
    out = {}
    for n in env.nodes:
        v = view(env, n)
        me = [m for m in (v or {}).get("members", []) if m.get("id") == n["name"]]
        if not me:
            return None
        out[n["name"]] = int(me[0].get("stats", {}).get("wal_backlog", 0))
    return out


def apply_rf(env: Env):
    """Bundle mode: give the cluster's keyspace --rf copies (Cluster → Storage)."""
    st, _, body = http(env, env.nodes[0], "GET", "/api/v1/cluster/storage")
    have = None
    if st == 200 and body and body.get("topology"):
        ks = body["topology"].get("keyspaces") or []
        have = max(ks[0].get("replication", {}).values(), default=None) if ks else None
    if have == env.rf:
        print(f"replication: {env.rf} copies already", flush=True)
        return
    st, _, body = http(env, env.nodes[0], "POST", "/api/v1/cluster/storage/copies", body={"copies": env.rf}, timeout=120)
    print(f"replication: {have} -> {env.rf} copies: HTTP {st} {body}", flush=True)


def num(v) -> float:
    """The first number in a loadgen summary value ("123456", "60.2 s")."""
    m = re.search(r"[-+]?\d+(?:\.\d+)?", str(v or "").replace(",", ""))
    return float(m.group()) if m else 0.0


def ensure_all(env: Env):
    """Start any node that is down (a failed test may leave one stopped) and wait until all agree."""
    for n in env.nodes:
        if view(env, n) is None:
            if env.bundle:
                docker(env, n, "cassandra", "start", check=False)
            else:
                write_config(env, n)
            start(env, n)
    wait("all nodes up and agreeing", lambda: agree(env, env.nodes), 300 if env.bundle else 60)


# ------------------------------------------------------------- failure tests
#
# Each records what a client sees on every node (write and read) while the
# failure lasts, and whether every accepted point is stored in the end.

RESULTS: dict[str, dict] = {}
# The current test's log file (per-test logs in the output folder).
LOG = None


def note(text: str):
    """Add a line to the current test's log."""
    if LOG is not None:
        LOG.write(time.strftime("%H:%M:%S ") + text.rstrip() + "\n")
        LOG.flush()


def probe(env: Env, n: dict, tag: str) -> dict:
    """One write and one read through node `n`: HTTP status (or error) and ms."""
    out = {}
    now = int(time.time() * 1000)
    body = json.dumps([{"name": "probe", "tags": {"node": n["name"], "t": tag}, "datapoints": [[now, 1]]}]).encode()
    q = json.dumps({"start_relative": {"value": 1, "unit": "hours"}, "metrics": [{"name": "probe"}]}).encode()
    for kind, path, data in (("write", "/api/v1/datapoints", body), ("read", "/api/v1/datapoints/query", q)):
        t0 = time.time()
        try:
            req = urllib.request.Request(env.url(n, path), data=data, headers={"content-type": "application/json"})
            if env.bundle:
                req.add_header("authorization", basic(env.password))
            with urllib.request.urlopen(req, timeout=15) as r:
                out[kind] = r.status
        except urllib.error.HTTPError as e:
            out[kind] = e.code
        except Exception as e:  # connection refused, timeout
            out[kind] = type(getattr(e, "reason", e)).__name__
        out[kind + "_ms"] = round((time.time() - t0) * 1000)
    return out


def probe_all(env: Env, tag: str) -> dict:
    return {n["name"]: probe(env, n, tag) for n in env.nodes}


def summary(procs: list[subprocess.Popen]) -> list[dict]:
    """Loadgen results without failing: accepted, refused, verify line, latency."""
    out = []
    for p in procs:
        text, _ = p.communicate(timeout=7200)
        out.append(parse_summary(text, p.returncode))
    return out


def parse_summary(text: str, rc) -> dict:
    note("loadgen output:\n" + text[-4000:])
    row = {"exit": rc}
    for line in text.splitlines():
        for key in ("elapsed", "points accepted", "points refused", "verify ", "latency", "errors "):
            if line.startswith(key):
                # The first verify line is the verdict; later ones are details.
                if key == "verify " and "verify" in row:
                    row.setdefault("verify notes", []).append(line[len(key):].strip())
                    continue
                row[key.strip()] = line[len(key):].strip()
    return row


def verified(rows: list[dict]) -> bool:
    return all(r.get("verify", "").startswith("OK") for r in rows)


def isolate(env: Env, n: dict, secs: int):
    """Cut a server off the network except SSH, for `secs` (reverted by itself)."""
    rules = ("iptables -N KXTEST 2>/dev/null; iptables -F KXTEST; "
             "iptables -A KXTEST -i lo -j RETURN; iptables -A KXTEST -p tcp --dport 22 -j RETURN; "
             "iptables -A KXTEST -p tcp --sport 22 -j RETURN; iptables -A KXTEST -j DROP; "
             "iptables -I INPUT -j KXTEST; iptables -I OUTPUT -j KXTEST")
    undo = "iptables -D INPUT -j KXTEST; iptables -D OUTPUT -j KXTEST; iptables -F KXTEST; iptables -X KXTEST"
    env.ssh(n["host"], f"sudo sh -c '{rules}' && (sudo nohup sh -c 'sleep {secs}; {undo}' >/dev/null 2>&1 &)")


def cassandra(env: Env, action: str):
    if env.bundle:  # every server's Cassandra: the whole ring is out
        for n in env.nodes:
            docker(env, n, "cassandra", action)
        return
    env.ssh(env.cfg["cassandra"].split(":")[0], f"sudo docker {action} cassandra >/dev/null", timeout=300)


def f1(env: Env):
    """Whole server lost (network cut): kx2."""
    victim = env.nodes[1]
    rest = [n for n in env.nodes if n is not victim]
    procs = loadgen(env, rest, "f1", 30_000, 120)
    time.sleep(20)
    before = probe_all(env, "before")
    isolate(env, victim, 45)
    t0 = time.time()
    during = probe_all(env, "during")
    t = wait("others drop it", lambda: agree(env, rest), 30)
    after_detect = probe_all(env, "detected")
    wait("network back and agreeing", lambda: agree(env, env.nodes), 120)
    healed = time.time() - t0
    rows = summary(procs)
    RESULTS["F1"] = {"before": before, "during": during, "after_detect": after_detect, "detect_s": round(t, 1),
                     "back_s": round(healed, 1), "load": rows}
    assert verified(rows), rows
    return f"detected in {t:.1f} s, back after {healed:.0f} s; all accepted points stored"


def f2(env: Env):
    """KairoX process down on one node: kx3 killed."""
    victim = env.nodes[2]
    rest = [n for n in env.nodes if n is not victim]
    procs = loadgen(env, rest, "f2", 30_000, 90)
    time.sleep(20)
    stop(env, victim, "KILL")
    during = probe_all(env, "during")
    t = wait("others drop it", lambda: agree(env, rest), 30)
    after_detect = probe_all(env, "detected")
    time.sleep(10)
    start(env, victim)
    wait("rejoin", lambda: agree(env, env.nodes), 60)
    rows = summary(procs)
    RESULTS["F2"] = {"during": during, "after_detect": after_detect, "detect_s": round(t, 1), "load": rows}
    assert verified(rows), rows
    return f"detected in {t:.1f} s; all accepted points stored"


def f3(env: Env):
    """Cassandra down for 60 s under load."""
    procs = loadgen(env, env.nodes, "f3", 30_000, 120, verify_wait=600)
    time.sleep(20)
    cassandra(env, "stop")
    time.sleep(10)
    during = probe_all(env, "during")
    backlog = {n["name"]: counter(env, n, "kairox_wal_backlog_records") for n in env.nodes}
    time.sleep(50)
    cassandra(env, "start")
    t0 = time.time()
    wait("reads work again", lambda: probe(env, env.nodes[0], "x")["read"] == 200, 300, every=3)
    back = time.time() - t0
    after = probe_all(env, "after")
    rows = summary(procs)
    RESULTS["F3"] = {"during": during, "wal_backlog_during": backlog, "reads_back_s": round(back, 1),
                     "after": after, "load": rows}
    assert verified(rows), rows
    return f"writes kept in the WAL; reads back {back:.0f} s after Cassandra started; all accepted points stored"


def f4(env: Env):
    """Everything down at once (all KairoX nodes killed, Cassandra stopped), then started again."""
    procs = loadgen(env, env.nodes[:1], "f4", 20_000, 30, verify_wait=900)
    time.sleep(40)  # sending done; points sit in WALs and Cassandra
    for n in env.nodes:
        stop(env, n, "KILL")
    cassandra(env, "stop")
    during = probe_all(env, "during")
    time.sleep(10)
    cassandra(env, "start")
    for n in env.nodes:
        start(env, n)
    t0 = time.time()
    wait("cluster back", lambda: agree(env, env.nodes), 300, every=3)
    wait("reads work", lambda: probe(env, env.nodes[0], "x")["read"] == 200, 300, every=3)
    back = time.time() - t0
    rows = summary(procs)
    RESULTS["F4"] = {"during": during, "back_s": round(back, 1), "load": rows}
    assert verified(rows), rows
    return f"back in {back:.0f} s; all accepted points stored"


# ---------------------------------------------------------- phase 4 tests

def http(env: Env, n: dict, method: str, path: str, body=None, timeout=30, password=None, raw=None,
         headers=None):
    """One admin call: (status, lowercased headers, parsed JSON or bytes).
    `raw` (a file object with a known size) streams a request body."""
    data = raw if raw is not None else (json.dumps(body).encode() if body is not None else None)
    req = urllib.request.Request(env.url(n, path), data=data, method=method)
    req.add_header("authorization", basic(password if password is not None else env.password))
    if body is not None:
        req.add_header("content-type", "application/json")
    for k, v in (headers or {}).items():
        req.add_header(k, v)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            status, hdrs, text = r.status, {k.lower(): v for k, v in r.headers.items()}, r.read()
    except urllib.error.HTTPError as e:
        status, hdrs, text = e.code, {k.lower(): v for k, v in e.headers.items()}, e.read()
    try:
        return status, hdrs, json.loads(text) if text else None
    except ValueError:
        return status, hdrs, text


def safe(name: str) -> str:
    return re.sub(r"[^A-Za-z0-9_]", "_", name)


def prefixes(env: Env, tag: str, targets: list[dict]) -> list[str]:
    """Metric prefixes loadgen used for `tag` on `targets`."""
    return [f"{tag}_{safe(t['name'])}" for t in targets]


def count(env: Env, n: dict, pre: list[str], password=None, metrics: int = 10) -> int:
    """Stored points of loadgen runs with these prefixes, read through `n`."""
    ms = [{"name": f"{p}.m{i}", "aggregators": [{"name": "count", "sampling": {"value": 100, "unit": "years"}}]}
          for p in pre for i in range(metrics)]
    q = {"start_absolute": 1, "end_absolute": int(time.time() * 1000) + 30 * 86_400_000, "metrics": ms}
    status, _, body = http(env, n, "POST", "/api/v1/datapoints/query", q, timeout=120, password=password)
    assert status == 200, f"count query on {n['name']}: {status} {body}"
    return int(sum(v[1] for qq in body["queries"] for r in qq["results"] for v in r.get("values", [])))


def wait_job(env: Env, n: dict, job_id: str, timeout: float, password=None) -> dict:
    out = {}

    def done():
        st, _, j = http(env, n, "GET", f"/api/v1/jobs/{job_id}", password=password)
        if st == 200 and j["status"] in ("succeeded", "failed", "cancelled"):
            out.update(j)
            return True
        return False

    wait(f"job {job_id} on {n['name']}", done, timeout, every=2)
    assert out["status"] == "succeeded", f"job {job_id} {out['status']}: {out.get('error')}"
    return out


def p2(env: Env):
    """Cassandra down 60 s under load: queries answer with X-KairoX-Partial;
    every accepted point stored afterwards, the same count on every server."""
    rate = int(os.environ.get("KX_P2_RATE", "30000"))
    tag = "p2_" + time.strftime("%H%M%S")
    procs = loadgen(env, env.nodes, tag, rate, 150, verify_wait=900)
    pre = prefixes(env, tag, env.nodes)
    q = {"start_relative": {"value": 1, "unit": "hours"}, "metrics": [{"name": f"{pre[0]}.m0"}]}
    time.sleep(20)
    cassandra(env, "stop")
    t0 = time.time()
    seen = []
    try:
        time.sleep(5)
        while time.time() - t0 < 60:
            for n in env.nodes:
                try:
                    st, h, _ = http(env, n, "POST", "/api/v1/datapoints/query", q, timeout=20)
                except Exception as e:  # timeout, refused
                    st, h = type(getattr(e, "reason", e)).__name__, {}
                seen.append({"node": n["name"], "s": round(time.time() - t0), "status": st,
                             "partial": h.get("x-kairox-partial", "")})
            time.sleep(10)
    finally:
        cassandra(env, "start")
    note("queries during the outage: " + json.dumps(seen))

    def whole():
        try:
            st, h, _ = http(env, env.nodes[0], "POST", "/api/v1/datapoints/query", q, timeout=20)
        except Exception:
            return False
        return st == 200 and "x-kairox-partial" not in h

    back = wait("whole answers again", whole, 900, every=5)
    rows = summary(procs)
    counts = {n["name"]: count(env, n, pre) for n in env.nodes}
    accepted = sum(num(r.get("points accepted")) for r in rows)
    RESULTS["P2"] = {"during": seen, "back_s": round(back), "counts": counts, "accepted": accepted, "load": rows}
    ok = [x for x in seen if x["status"] == 200 and x["partial"] == "storage-unavailable"]
    msg = (f"{len(ok)}/{len(seen)} queries during the outage 200 + partial; whole again {back:.0f} s after start; "
           f"accepted {accepted:.0f}, stored {sorted(set(counts.values()))}")
    assert seen and len(ok) == len(seen), msg
    assert verified(rows), f"ledger mismatch: {msg}"
    assert len(set(counts.values())) == 1 and accepted == list(counts.values())[0], msg
    return msg


SCRATCH = "kx-p4-restore"
SCRATCH_PORT = int(os.environ.get("KX_P4_PORT", "18080"))


def scratch_start(env: Env, n: dict, keyspace: str) -> tuple[dict, str]:
    """A throwaway KairoX (same image, own keyspace, not in the cluster) on
    `n`, for restoring a snapshot into a fresh keyspace. Returns the node
    entry and its admin password."""
    s = env.sudo
    kx = (f"$({s}docker ps -aq --filter label=com.docker.compose.project={env.project} "
          f"--filter label=com.docker.compose.service=kairox | head -n1)")
    toml = f"""[node]
role = "all"
data_dir = "/var/lib/kairox"
[http]
listen = "0.0.0.0:{SCRATCH_PORT}"
[storage]
backend = "cassandra"
[storage.cassandra]
contact_points = ["{n['host']}:9042", "127.0.0.1:9042"]
keyspace = "{keyspace}"
security_keyspace = "{keyspace}_sec"
[security]
access_mode = "authenticated"
"""
    env.ssh(n["host"], f"{s}docker rm -f {SCRATCH} >/dev/null 2>&1; {s}rm -rf /var/tmp/{SCRATCH}; "
            f"{s}mkdir -p /var/tmp/{SCRATCH}/data && {s}chmod 0777 /var/tmp/{SCRATCH}/data && "
            f"{s}tee /var/tmp/{SCRATCH}/kairox.toml >/dev/null && {s}chmod 0644 /var/tmp/{SCRATCH}/kairox.toml && "
            f"{s}docker run -d --name {SCRATCH} --network host "
            f"-v /var/tmp/{SCRATCH}/kairox.toml:/etc/kairox/kairox.toml:ro -v /var/tmp/{SCRATCH}/data:/var/lib/kairox "
            f"$({s}docker inspect -f '{{{{.Config.Image}}}}' {kx}) >/dev/null", stdin=toml)
    token = ""
    for _ in range(180):
        token = env.ssh(n["host"], f"{s}docker logs {SCRATCH} 2>&1 | sed 's/\\x1b\\[[0-9;]*m//g' | "
                        "grep -o 'setup_token=[A-Za-z0-9_-]*' | tail -1", check=False).strip()
        if token:
            break
        time.sleep(1)
    assert token, "the restore server printed no setup token"
    node = {"name": SCRATCH, "host": n["host"], "http": SCRATCH_PORT}
    password = secrets.token_urlsafe(18)
    st, _, body = http(env, node, "POST", "/api/v1/auth/setup",
                       {"token": token.split("=", 1)[1], "password": password}, password="")
    assert st == 204, f"setting the restore server's password: {st} {body}"
    return node, password


def scratch_cleanup(env: Env):
    """Remove the throwaway server and its keyspaces, on every server."""
    s = env.sudo
    for n in env.nodes:
        env.ssh(n["host"], f"{s}docker rm -f {SCRATCH} >/dev/null 2>&1; {s}rm -rf /var/tmp/{SCRATCH}", check=False)
    for ks in RESULTS.get("_scratch_keyspaces", {}).get("list", []):
        cql = f"DROP KEYSPACE IF EXISTS {ks}; DROP KEYSPACE IF EXISTS {ks}_sec;"
        n = env.nodes[0]
        c = (f"$({s}docker ps -q --filter label=com.docker.compose.project={env.project} "
             f"--filter label=com.docker.compose.service=cassandra | head -n1)")
        env.ssh(n["host"], f'{s}docker exec {c} cqlsh {n["host"]} -e "{cql}" || {s}docker exec {c} cqlsh -e "{cql}"',
                check=False, timeout=300)


def p4(env: Env):
    """Snapshot on one server, download from a different one, upload and
    restore into a fresh keyspace: counts match."""
    assert env.bundle, "P4 runs in bundle mode (it starts a throwaway server from the bundle's image)"
    assert len(env.nodes) >= 2, "P4 needs two servers"
    a, b = env.nodes[0], env.nodes[1]
    tag = "p4_" + time.strftime("%H%M%S")
    rows = summary(loadgen(env, env.nodes, tag, 20_000, 30, verify_wait=600))
    assert verified(rows), rows
    pre = prefixes(env, tag, env.nodes)
    before = count(env, a, pre)
    st, _, job = http(env, a, "POST", "/api/v1/jobs", {"type": "db_snapshot", "keep_days": 1})
    assert st == 202, f"snapshot: {st} {job}"
    job = wait_job(env, a, job["id"], 3600)
    f = job["files"][0]
    note(f"snapshot {job['id']} on {a['name']}: {f['name']} {f['bytes']} bytes")
    wait(f"{b['name']} lists the snapshot", lambda: http(env, b, "GET", f"/api/v1/jobs/{job['id']}")[0] == 200, 120, every=3)
    keyspace = f"kx_p4_{int(time.time())}"
    RESULTS.setdefault("_scratch_keyspaces", {"list": []})["list"].append(keyspace)
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / f["name"]
        t0 = time.time()
        req = urllib.request.Request(env.url(b, f"/api/v1/jobs/{job['id']}/files/{f['name']}"))
        req.add_header("authorization", basic(env.password))
        h = hashlib.sha256()
        with urllib.request.urlopen(req, timeout=600) as r, open(path, "wb") as out:
            while chunk := r.read(1 << 20):
                h.update(chunk)
                out.write(chunk)
        dl = time.time() - t0
        size = path.stat().st_size
        assert size == f["bytes"] and h.hexdigest() == f["sha256"], f"downloaded {size} bytes, sha {h.hexdigest()}"
        node, pw = scratch_start(env, a, keyspace)
        try:
            with open(path, "rb") as body:
                st, _, up = http(env, node, "POST", "/api/v1/jobs/snapshots/upload?file_name=p4", raw=body,
                                 timeout=3600, password=pw, headers={"content-length": str(size),
                                                                     "content-type": "application/octet-stream"})
            assert st == 202, f"upload: {st} {up}"
            wait_job(env, node, up["id"], 600, password=pw)
            st, _, rj = http(env, node, "POST", "/api/v1/jobs",
                             {"type": "db_restore", "snapshot": up["id"], "confirm": "RESTORE"}, password=pw)
            assert st == 202, f"restore: {st} {rj}"
            wait_job(env, node, rj["id"], 7200, password=pw)
            after = count(env, node, pre, password=pw)
        finally:
            scratch_cleanup(env)
    http(env, a, "DELETE", f"/api/v1/jobs/{job['id']}")
    RESULTS["P4"] = {"snapshot_bytes": size, "download_s": round(dl, 1), "from": b["name"], "taken_on": a["name"],
                     "before": before, "restored": after}
    msg = (f"{size} bytes taken on {a['name']}, downloaded from {b['name']} in {dl:.1f} s (sha256 ok); "
           f"points {before} before, {after} restored into {keyspace}")
    assert before == after and before > 0, msg
    return msg


DELETE_KEY = "security.signatures.deletes"


def unsigned_delete(env: Env, n: dict) -> int:
    body = {"start_absolute": 1, "end_absolute": 2, "metrics": [{"name": "kx_p6_probe"}]}
    return http(env, n, "POST", "/api/v1/datapoints/delete", body)[0]


def p6(env: Env):
    """Signatures for deletes switched on one server apply to all within 60 s."""
    a, others = env.nodes[0], env.nodes[1:]
    t0 = time.time()
    try:
        st, _, body = http(env, a, "PATCH", "/api/v1/settings", {"values": {DELETE_KEY: True}})
        assert st == 200, f"setting {DELETE_KEY} on {a['name']}: {st} {body}"
        took = {}
        for n in [a] + others:
            wait(f"unsigned delete answers 428 on {n['name']}", lambda n=n: unsigned_delete(env, n) == 428,
                 max(1.0, 60 - (time.time() - t0)), every=2)
            took[n["name"]] = round(time.time() - t0, 1)
    finally:
        reset_settings(env)
    RESULTS["P6"] = {"set_on": a["name"], "seconds_until_428": took}
    return f"set on {a['name']}; unsigned delete 428 on every server after {took} s; reset"


def reset_settings(env: Env):
    """Back to the default (no signature for deletes), through any live server."""
    for n in env.nodes:
        try:
            st, _, _ = http(env, n, "POST", "/api/v1/settings/reset", {"keys": [DELETE_KEY]})
            if st == 200:
                return True
        except Exception:
            continue
    return False


ROOT = Path(__file__).resolve().parents[2]


def bundle_paths_sh(sudo: str, project: str, app_dir: str = "/opt/kairox") -> str:
    """Shell that sets $cfg (KairoX's config on the host) and $dd (its data
    folder on the host) for a bundle install: the config folder from the
    bundle's .env, data_dir from that config, and the host folder mounted
    there in the kairox container (else KAIROX_DATA_DIR/kairox from .env)."""
    fmt = "'{{range .Mounts}}{{if eq .Destination \"'\"$cdata\"'\"}}{{.Source}}{{end}}{{end}}'"
    return (
        f"envf={app_dir}/.env; "
        f"cdir=$({sudo}sed -n 's/^KAIROX_CONFIG_DIR=//p' $envf 2>/dev/null | tail -n1); cfg=${{cdir:-/etc/kairox}}/kairox.toml; "
        f"cdata=$({sudo}sed -n 's/^[[:space:]]*data_dir[[:space:]]*=[[:space:]]*\"\\(.*\\)\".*/\\1/p' $cfg 2>/dev/null | head -n1); "
        "cdata=${cdata:-/var/lib/kairox}; "
        f"kx=$({sudo}docker ps -q --filter label=com.docker.compose.project={project} "
        f"--filter label=com.docker.compose.service=kairox | head -n1); "
        f"dd=$([ -n \"$kx\" ] && {sudo}docker inspect -f {fmt} \"$kx\" 2>/dev/null); "
        f"if [ -z \"$dd\" ]; then dd=$({sudo}sed -n 's/^KAIROX_DATA_DIR=//p' $envf 2>/dev/null | tail -n1); "
        "dd=${dd:-/var/lib/kairox}/kairox; fi; "
    )


def iq_cmd(env: Env, n: dict) -> str:
    """Run scripts/validation/iq.sh (sent on stdin) on the server."""
    s = env.sudo
    if env.bundle:
        return (bundle_paths_sh(s, env.project) +
                f"echo \"iq: config $cfg, data folder $dd\" >&2; "
                f"{s}docker cp $kx:/usr/bin/kairox /tmp/kx-iq-kairox >/dev/null && "
                f"{s}bash -s -- --binary /tmp/kx-iq-kairox --config \"$cfg\" "
                f"--data-dir \"$dd\" --url http://127.0.0.1:{http_port(n)}; rc=$?; "
                f"{s}rm -f /tmp/kx-iq-kairox; exit $rc")
    return (f"bash -s -- --binary ~/{DIR}/kairox --config /home/{env.user}/{d(n)}/kairox.toml "
            f"--data-dir {data_dir(env, n)} --url http://127.0.0.1:{http_port(n)}")


def access_mode(env: Env, n: dict) -> str:
    st, _, body = http(env, n, "GET", "/api/v1/settings")
    if st == 200:
        for e in body.get("settings", []):
            if e.get("key") == "security.access_mode" and e.get("value"):
                return e["value"]
    return "authenticated"


def p8(env: Env):
    """Installation and operational qualification (iq.sh, oq.py) on every server."""
    iq_script = (ROOT / "scripts/validation/iq.sh").read_text()
    res, bad = {}, []
    for n in env.nodes:
        r = subprocess.run(["ssh", "-i", env.key, "-o", "BatchMode=yes", f"{env.user}@{n['host']}", iq_cmd(env, n)],
                           input=iq_script, capture_output=True, text=True, timeout=600)
        note(f"iq.sh on {n['name']} (exit {r.returncode}):\n{r.stdout}{r.stderr[-1000:]}")
        mode = access_mode(env, n)
        o = subprocess.run([sys.executable, str(ROOT / "scripts/validation/oq.py"), "--url", env.url(n, ""),
                            "--user", "admin", "--password-env", "OQ_PASSWORD", "--expect-mode", mode],
                           env={**os.environ, "OQ_PASSWORD": env.password}, capture_output=True, text=True,
                           timeout=900)
        note(f"oq.py on {n['name']} (exit {o.returncode}, mode {mode}):\n{o.stdout}{o.stderr[-1000:]}")
        tally = lambda t: {k: sum(1 for x in t.splitlines() if x.startswith(k + " ")) for k in ("PASS", "FAIL", "SKIP")}
        res[n["name"]] = {"iq": tally(r.stdout), "oq": tally(o.stdout)}
        if r.returncode != 0:
            bad.append(f"iq {n['name']}")
        if o.returncode != 0:
            bad.append(f"oq {n['name']}")
    RESULTS["P8"] = res
    msg = "; ".join(f"{k}: iq {v['iq']['PASS']}/{v['iq']['FAIL']}/{v['iq']['SKIP']}, "
                    f"oq {v['oq']['PASS']}/{v['oq']['FAIL']}/{v['oq']['SKIP']} (pass/fail/skip)" for k, v in res.items())
    assert not bad, f"failed: {', '.join(bad)}; {msg}"
    return msg


TESTS = {"T1": t1, "T2": t2, "T3": t3, "T4": t4_t5, "T6": t6, "T8": t8, "T13": t13, "F1": f1, "F2": f2, "F3": f3, "F4": f4,
         "P2": p2, "P4": p4, "P6": p6, "P8": p8}
# `phase4`: quick checks first, the 30-minute gate last.
PHASE4 = ["P8", "P6", "P4", "P2", "T13"]
# Tests that need this tool's own processes (configs, secrets): not in bundle mode.
OWN_PROCESS_ONLY = {"T1", "T8"}
# Tests that need the bundle's containers.
BUNDLE_ONLY = {"P4"}


def setup(env: Env):
    """Copy the build and TLS files, write configs, set the admin password."""
    b = env.cfg["build"]
    tls = f"~/{DIR}/tls"
    env.ssh(env.first, f"mkdir -p {tls} && cd {tls} && test -f ca.pem || ("
            "openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj /CN=kx-test-ca -keyout ca.key -out ca.pem && "
            "openssl req -newkey rsa:2048 -nodes -subj /CN=kairox-node -keyout node.key -out node.csr && "
            "printf 'subjectAltName=DNS:kairox-node\\nextendedKeyUsage=serverAuth,clientAuth' > ext && "
            "openssl x509 -req -in node.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 30 -extfile ext -out node.pem"
            ") >/dev/null 2>&1; chmod 600 *.key")
    env.ssh(env.first, f"cp {b}/kairox {b}/kairox-loadgen ~/{DIR}/")
    copied = {env.first}
    for n in env.nodes:
        if n["host"] not in copied:
            copied.add(n["host"])
            env.ssh(n["host"], f"mkdir -p ~/{DIR}")
            # Copy between the servers through this machine (scp -3 drops large files).
            with tempfile.TemporaryDirectory() as tmp:
                scp = ["scp", "-q", "-r", "-i", env.key, "-o", "BatchMode=yes"]
                subprocess.run(scp + [f"{env.user}@{env.first}:{DIR}/kairox", f"{env.user}@{env.first}:{DIR}/tls", tmp],
                               check=True)
                subprocess.run(scp + [os.path.join(tmp, "kairox"), os.path.join(tmp, "tls"),
                                      f"{env.user}@{n['host']}:{DIR}/"], check=True)
            env.ssh(n["host"], f"chmod +x ~/{DIR}/kairox")  # scp from Windows drops the mode
        write_config(env, n)
    first_log = log_path(env, env.nodes[0])
    seen = int(env.ssh(env.first, f"cat {first_log} 2>/dev/null | wc -l", check=False).strip() or 0)
    start(env, env.nodes[0])
    # Only this start's lines: an old token in the log would be refused. Creating
    # the keyspaces on a multi-node Cassandra can take a while.
    token, ready = "", ""
    for _ in range(120):
        new = f"tail -n +{seen + 1} {first_log} | sed 's/\\x1b\\[[0-9;]*m//g'"
        token = env.ssh(env.first, f"{new} | grep -o 'setup_token=[A-Za-z0-9_-]*' | tail -1", check=False).strip()
        ready = env.ssh(env.first, f"{new} | grep -c ' ready '", check=False).strip()
        if token or ready not in ("", "0"):
            break
        time.sleep(1)
    token = token.split("=", 1)[-1] if token else ""
    if not token:
        print("no setup token in this start's log: the admin password was set before")
    if token:
        body = json.dumps({"token": token, "password": env.password}).encode()
        req = urllib.request.Request(env.url(env.nodes[0], "/api/v1/auth/setup"), data=body,
                                     headers={"content-type": "application/json"})
        urllib.request.urlopen(req, timeout=10)
    stop(env, env.nodes[0])
    print("setup done")


def teardown(env: Env):
    for n in env.nodes:
        stop(env, n)
    print("nodes stopped; drop keyspaces", KEYSPACE, f"{KEYSPACE}_sec", "when done")


def parse_args(argv: list[str]) -> argparse.Namespace:
    ap = argparse.ArgumentParser(
        prog="run.py", description="KairoX multi-server tests (see tools/cluster-test/README.md).")
    ap.add_argument("hosts", nargs="?", help="own-process mode: the hosts.json file")
    ap.add_argument("tests", nargs="*", help="test names, 'all', 'phase4', or (own-process mode) setup/teardown")
    ap.add_argument("--servers", help="bundle mode: comma-separated server addresses (one kairox + one cassandra "
                                      "container each, already in one cluster)")
    ap.add_argument("--ssh-key", help="bundle mode: SSH private key for the servers")
    ap.add_argument("--user", default="root", help="SSH user (sudo without a password if not root) [root]")
    ap.add_argument("--port", type=int, default=8080, help="KairoX HTTP port on the servers [8080]")
    ap.add_argument("--password-file", help="admin password file [read from the first server's "
                                            f"{CREDENTIALS}]")
    ap.add_argument("--loadgen", default=str(Path(__file__).resolve().parents[2] / "target/release/kairox-loadgen"),
                    help="local kairox-loadgen binary, copied to the first server [target/release/kairox-loadgen]")
    ap.add_argument("--out", help="folder for summary.txt and per-test logs [cluster-test-results/<time>]")
    ap.add_argument("--rf", type=int, default=2, choices=[1, 2, 3],
                    help="copies of every point in the test keyspace (replication factor) [2]")
    ap.add_argument("--max-drain", type=float, default=900,
                    help="T13: most seconds from the end of the load until every write-ahead backlog is 0 [900]")
    a = ap.parse_args(argv)
    if a.hosts and not a.hosts.endswith(".json"):  # bundle mode: the first name is a test
        a.tests.insert(0, a.hosts)
        a.hosts = None
    if a.servers:
        if a.hosts:
            ap.error("give either a hosts.json file or --servers, not both")
        if not a.ssh_key:
            ap.error("--servers needs --ssh-key")
        a.servers = [x.strip() for x in a.servers.split(",") if x.strip()]
        if not a.servers:
            ap.error("--servers is empty")
    elif not a.hosts:
        ap.error("give a hosts.json file or --servers and --ssh-key")
    if not a.tests:
        ap.error("name the tests to run ('phase4', 'all' or names)")
    known = set(TESTS) | {"all", "phase4", "setup", "teardown"}
    unknown = [t for t in a.tests if t not in known]
    if unknown:
        ap.error(f"unknown test {', '.join(unknown)}; known: {', '.join(sorted(known))}")
    return a


def test_names(a: argparse.Namespace) -> list[str]:
    if a.tests == ["phase4"]:
        return list(PHASE4)
    if a.tests == ["all"]:
        skip = OWN_PROCESS_ONLY if a.servers else BUNDLE_ONLY
        return [t for t in TESTS if t not in skip]
    return [x for t in a.tests for x in (PHASE4 if t == "phase4" else [t])]


def summary_line(name: str, ok: bool, secs: float, text: str) -> str:
    text = " ".join(str(text).split())
    return f"{'PASS' if ok else 'FAIL'} {name} ({secs:.0f} s): {text}"


def write_summary(path: Path, lines: list[str]):
    path.write_text("".join(line + "\n" for line in lines))


def bundle_env(a: argparse.Namespace) -> Env:
    nodes = [{"name": h, "host": h, "http": a.port} for h in a.servers]
    cfg = {"ssh_key": a.ssh_key, "user": a.user, "nodes": nodes, "rf": a.rf, "max_drain": a.max_drain}
    if a.password_file:
        cfg["password"] = Path(os.path.expanduser(a.password_file)).read_text().strip()
    env = Env(cfg, bundle=True)
    if not env.password:
        env.password = env.ssh(env.first, f"{env.sudo}sed -n 's/^admin_password=//p' {CREDENTIALS} | tail -n1").strip()
        if not env.password:
            raise SystemExit(f"no admin password: give --password-file (none in {CREDENTIALS} on {env.first})")
    # Cluster node ids name the servers (gossip, shard owners).
    for n in env.nodes:
        v = view(env, n)
        if not v or not v.get("enabled"):
            raise SystemExit(f"{n['host']}:{n['http']}: KairoX not answering, or not in a cluster (or wrong password)")
        n["name"] = v["node_id"]
    lg = Path(a.loadgen)
    if not lg.is_file():
        raise SystemExit(f"{lg}: no kairox-loadgen (cargo build --release -p kairox-loadgen, or --loadgen PATH)")
    env.ssh(env.first, f"mkdir -p ~/{DIR}")
    subprocess.run(["scp", "-q", "-i", env.key, "-o", "BatchMode=yes", str(lg), f"{env.user}@{env.first}:{DIR}/kairox-loadgen"],
                   check=True)
    env.ssh(env.first, f"chmod +x ~/{DIR}/kairox-loadgen")
    return env


def cleanup(env: Env):
    """Undo test settings and leftovers, and leave every container running."""
    if env.bundle:
        for n in env.nodes:
            docker(env, n, "cassandra", "start", check=False)
            docker(env, n, "kairox", "start", check=False)
        scratch_cleanup(env)
    reset_settings(env)


def main(argv=None):
    global LOG
    a = parse_args(sys.argv[1:] if argv is None else argv)
    env = bundle_env(a) if a.servers else Env.from_file(a.hosts)
    env.rf, env.max_drain = a.rf, a.max_drain
    if a.tests == ["setup"]:
        return setup(env)
    if a.tests == ["teardown"]:
        return teardown(env)
    names = test_names(a)
    if env.bundle and OWN_PROCESS_ONLY & set(names):
        raise SystemExit(f"{', '.join(sorted(OWN_PROCESS_ONLY & set(names)))} need own-process mode (hosts.json)")
    if env.bundle:
        try:
            apply_rf(env)
        except Exception as e:
            print(f"replication: could not set {env.rf} copies: {e}")
    out = Path(a.out or f"cluster-test-results/{time.strftime('%Y%m%d-%H%M%S')}")
    out.mkdir(parents=True, exist_ok=True)
    lines, failed = [], 0
    try:
        for name in names:
            t0 = time.time()
            LOG = open(out / f"{name}.log", "w")
            try:
                if name != "T1":
                    ensure_all(env)
                text, ok = TESTS[name](env), True
            except Exception as e:  # report and go on
                text, ok = f"{type(e).__name__}: {e}", False
                failed += 1
            note(("PASS " if ok else "FAIL ") + str(text))
            if name in RESULTS:
                note("results: " + json.dumps(RESULTS[name], indent=1, default=str))
            LOG.close()
            LOG = None
            lines.append(summary_line(name, ok, time.time() - t0, text))
            print(lines[-1], flush=True)
            write_summary(out / "summary.txt", lines)
    finally:
        try:
            cleanup(env)
        except Exception as e:
            print(f"cleanup: {e}")
    results = {k: v for k, v in RESULTS.items() if not k.startswith("_")}
    if results:
        (out / "results.json").write_text(json.dumps(results, indent=1, default=str))
    print("summary in", out / "summary.txt")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
