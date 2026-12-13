#!/usr/bin/env python3
"""Multi-server cluster tests (docs/testing/cluster-test-plan.md).

Test tool only. Drives KairoX nodes on real servers over SSH, writes load with
kairox-loadgen, and checks /api/v1/cluster on every node.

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

import base64
import json
import os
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


def d(n: dict) -> str:
    return n.get("dir", DIR)


def http_port(n: dict) -> int:
    return n.get("http", HTTP)


def rpc_port(n: dict) -> int:
    return n.get("rpc", RPC)


class Env:
    def __init__(self, path: str):
        self.cfg = json.loads(Path(path).read_text())
        self.key = os.path.expanduser(self.cfg["ssh_key"])
        self.user = self.cfg["user"]
        self.nodes = self.cfg["nodes"]
        self.first = self.nodes[0]["host"]
        state = Path(os.path.expanduser(self.cfg.get("state_dir", "~/.kairox-cluster-test")))
        state.mkdir(parents=True, exist_ok=True)
        self.secret = self._keep(state / "secret", lambda: secrets.token_urlsafe(24))
        self.password = self._keep(state / "admin", lambda: secrets.token_urlsafe(18))

    @staticmethod
    def _keep(p: Path, make) -> str:
        if not p.exists():
            p.write_text(make())
            p.chmod(0o600)
        return p.read_text().strip()

    def ssh(self, host: str, cmd: str, check=True, timeout=600) -> str:
        r = subprocess.run(
            ["ssh", "-i", self.key, "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=accept-new",
             f"{self.user}@{host}", cmd],
            capture_output=True, text=True, timeout=timeout,
        )
        if check and r.returncode != 0:
            raise RuntimeError(f"{host}: {cmd[:80]}: {r.stderr.strip()[-400:]}")
        return r.stdout

    def url(self, n: dict, path: str) -> str:
        return f"http://{n['host']}:{http_port(n)}{path}"

    def get(self, n: dict, path: str, admin=True, timeout=5):
        req = urllib.request.Request(self.url(n, path))
        if admin:
            tok = base64.b64encode(f"admin:{self.password}".encode()).decode()
            req.add_header("authorization", f"Basic {tok}")
        with urllib.request.urlopen(req, timeout=timeout) as r:
            body = r.read()
            return json.loads(body) if body and path != "/metrics" else body.decode()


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
    """Optional `replication` in the server file, e.g. {"dc_write": 3}."""
    r = env.cfg.get("replication")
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


def start(env: Env, n: dict):
    env.ssh(n["host"], f"cd ~/{d(n)} && (nohup ~/{DIR}/kairox --config /home/{env.user}/{d(n)}/kairox.toml >> {log_path(env, n)} 2>&1 &) ; sleep 0.5")


def stop(env: Env, n: dict, signal="TERM"):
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
        cmd = (f"~/{DIR}/kairox-loadgen --url {env.url(n, '')} --series 2000 --rate {per} --duration {secs} "
               f"--prefix {prefix}_{n['name']} --verify --verify-wait {verify_wait}")
        # Keep the output on the host too, so a timeout here never loses the counts.
        log = f"~/{DIR}/{prefix}_{n['name']}.log"
        cmd = f"{cmd} > {log} 2>&1; rc=$?; cat {log}; exit $rc"
        procs.append(subprocess.Popen(
            ["ssh", "-i", env.key, "-o", "BatchMode=yes", f"{env.user}@{env.first}", cmd],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True))
    return procs


def finish(procs: list[subprocess.Popen], timeout: int = 900) -> list[str]:
    out = []
    for p in procs:
        text, _ = p.communicate(timeout=timeout)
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
    """Gate: 280k points/s for 30 min, one node killed a third of the way in.
    KX_GATE_SECS shortens it and KX_GATE_RATE lowers it on small test machines."""
    secs = int(os.environ.get("KX_GATE_SECS", "1800"))
    rate = int(os.environ.get("KX_GATE_RATE", "280000"))
    procs = loadgen(env, env.nodes[:-1], "gate", rate, secs, verify_wait=900)
    time.sleep(secs // 3)
    stop(env, env.nodes[-1], "KILL")
    try:
        res = finish(procs, timeout=secs + 900 + 120)
    finally:
        start(env, env.nodes[-1])
    return " | ".join(res)


def ensure_all(env: Env):
    """Start any node that is down (a failed test may leave one stopped) and wait until all agree."""
    for n in env.nodes:
        if view(env, n) is None:
            write_config(env, n)
            start(env, n)
    wait("all nodes up and agreeing", lambda: agree(env, env.nodes), 60)


# ------------------------------------------------------------- failure tests
#
# Each records what a client sees on every node (write and read) while the
# failure lasts, and whether every accepted point is stored in the end.

RESULTS: dict[str, dict] = {}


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
        text, _ = p.communicate(timeout=1800)
        row = {"exit": p.returncode}
        for line in text.splitlines():
            for key in ("points accepted", "points refused", "verify ", "latency", "errors "):
                if line.startswith(key):
                    row[key.strip()] = line[len(key):].strip()
        out.append(row)
    return out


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


TESTS = {"T1": t1, "T2": t2, "T3": t3, "T4": t4_t5, "T6": t6, "T8": t8, "T13": t13, "F1": f1, "F2": f2, "F3": f3, "F4": f4}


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


def main():
    env = Env(sys.argv[1])
    args = sys.argv[2:]
    if args == ["setup"]:
        return setup(env)
    if args == ["teardown"]:
        return teardown(env)
    names = list(TESTS) if args == ["all"] else args
    failed = 0
    for name in names:
        t0 = time.time()
        try:
            if name != "T1":
                ensure_all(env)
            note = TESTS[name](env)
            print(f"PASS {name} ({time.time() - t0:.0f} s): {note}")
        except Exception as e:  # report and go on
            failed += 1
            print(f"FAIL {name} ({time.time() - t0:.0f} s): {e}")
    if RESULTS:
        out = Path(sys.argv[1]).with_name("results.json")
        old = json.loads(out.read_text()) if out.exists() else {}
        old.update(RESULTS)
        out.write_text(json.dumps(old, indent=1))
        print("results in", out)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
