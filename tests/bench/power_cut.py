#!/usr/bin/env python3
"""Simulated power cut for KairoX and Cassandra on one server (run as root, throwaway setup only).
power_cut.py <kairox binary> <http port> <confirm_hold_secs> <rounds>
Both keep their data on an ext4 file of their own. EXT4_IOC_SHUTDOWN stops that file system without
writing what is still in memory, which is what a power cut leaves on the disk.
Set SYNC_MS to change how often Cassandra puts its log on disk (default 10000)."""
import fcntl, http.client, json, os, struct, subprocess, sys, threading, time
BIN, PORT, HOLD, ROUNDS = sys.argv[1], int(sys.argv[2]), sys.argv[3], int(sys.argv[4])
N = f"pl{PORT}"; IMG, MNT = f"/tmp/{N}.img", f"/tmp/{N}"
sh = lambda *a, check=True: subprocess.run(a, check=check, capture_output=True, text=True).stdout.strip()
sh("truncate", "-s", "3G", IMG); sh("mkfs.ext4", "-q", "-F", IMG); os.makedirs(MNT, exist_ok=True); sh("mount", "-o", "loop", IMG, MNT)
os.makedirs(MNT + "/cass"); os.chown(MNT + "/cass", 999, 999)
sh("docker", "run", "-d", "--name", N, "-v", MNT + "/cass:/var/lib/cassandra", "-e", "MAX_HEAP_SIZE=1G", "-e", "HEAP_NEWSIZE=256M", "cassandra:5.0")


SYNC = os.environ.get("SYNC_MS")  # Cassandra's commitlog_sync_period, default 10000
if SYNC:
    time.sleep(3); sh("docker", "exec", N, "sed", "-i", f"s/^commitlog_sync_period:.*/commitlog_sync_period: {SYNC}ms/", "/etc/cassandra/cassandra.yaml")
    sh("docker", "restart", N); print(sh("docker", "exec", N, "grep", "^commitlog_sync_period", "/etc/cassandra/cassandra.yaml"), flush=True)


def call(m, path, b=None):
    c = http.client.HTTPConnection("127.0.0.1", PORT, timeout=20)
    c.request(m, path, json.dumps(b) if b else None, {"Content-Type": "application/json"})
    r = c.getresponse(); t = r.read()
    return r.status, t, r.getheader("X-KairoX-Partial")


def start():
    for _ in range(120):
        if subprocess.run(["docker", "exec", N, "cqlsh", "-e", "select key from system.local"], capture_output=True).returncode == 0: break
        time.sleep(1)
    ip = sh("docker", "inspect", "-f", "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}", N)
    open(f"/tmp/{N}.toml", "w").write(f'[node]\ndata_dir="{MNT}/kx"\n[http]\nlisten="127.0.0.1:{PORT}"\n[wal]\nconfirm_hold_secs={HOLD}\n[storage]\nbackend="cassandra"\n[storage.cassandra]\ncontact_points=["{ip}:9042"]\nwrite_datacenter="datacenter1"\nreplication={{datacenter1=1}}\n')
    p = subprocess.Popen([BIN, "--config", f"/tmp/{N}.toml"], stdout=open(f"/tmp/{N}.log", "a"), stderr=subprocess.STDOUT, cwd="/tmp")
    for _ in range(120):
        try:
            if b"\nkairox_wal_backlog_records 0" in call("GET", "/metrics")[1]: return p
        except OSError: pass
        time.sleep(.5)
    sys.exit("KairoX did not start")


p = start()
for k in range(ROUNDS):
    m, sent, stop, t0 = f"power.{k + 1}", {}, threading.Event(), int(time.time() * 1000)
    def push(w):
        i = w
        while not stop.is_set():
            try: code = call("POST", "/api/v1/datapoints", [{"name": m, "timestamp": t0 + i, "value": i, "tags": {"s": str(i % 64)}}])[0]
            except (OSError, http.client.HTTPException): return
            if code not in (200, 204): return
            sent[i] = time.time(); i += 8; time.sleep(.02)
    ts = [threading.Thread(target=push, args=(w,)) for w in range(8)]; [t.start() for t in ts]
    time.sleep(26 + 3.3 * k)
    fd = os.open(MNT, os.O_RDONLY); cut = time.time(); fcntl.ioctl(fd, 0x8004587D, struct.pack("I", 2)); os.close(fd)
    stop.set(); p.kill(); p.wait(); sh("docker", "kill", N); [t.join() for t in ts]
    said = {i: t for i, t in sent.items() if t <= cut}
    for _ in range(30):
        if subprocess.run(["umount", MNT], capture_output=True).returncode == 0: break
        time.sleep(.5)
    else: sys.exit("umount failed")
    sh("mount", "-o", "loop", IMG, MNT); sh("docker", "start", N); p = start(); time.sleep(3)
    code, t, partial = call("POST", "/api/v1/datapoints/query", {"start_absolute": t0 - 60000, "metrics": [{"name": m, "tags": {}}]})
    assert code == 200 and not partial, (code, t[:200])
    got = {v[0] - t0 for q in json.loads(t)["queries"] for x in q["results"] for v in x["values"]}
    gone = [cut - said[i] for i in said if i not in got]
    print(json.dumps({"hold": HOLD, "cut": k + 1, "answered_as_saved": len(said), "missing": len(gone),
                      "missing_seconds_before_cut": [round(max(gone), 1), round(min(gone), 1)] if gone else []}), flush=True)
p.kill(); p.wait(); sh("docker", "rm", "-f", N); sh("umount", MNT); os.remove(IMG)
