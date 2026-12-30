#!/usr/bin/env python3
"""Does Cassandra itself keep the rows it confirmed? No KairoX involved.

  cassandra_direct.py <address> <container> <copies> <stop|kill|none> <rounds> [pause]

Writes rows straight into Cassandra (own keyspace), stops or kills the Cassandra
container in the middle (or, with a pause, that many seconds after the last
confirmed write), starts it again and counts which confirmed rows are gone.
Needs only Python 3 and docker. Drops its keyspace at the end.
"""
import collections, json, re, socket, struct, subprocess, sys, threading, time

HOST, BOX, COPIES, HOW, ROUNDS = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4], int(sys.argv[5])
PAUSE = float(sys.argv[6]) if len(sys.argv) > 6 else None  # None: crash while writing
KS, KEYS, WRITERS = f"kairox_losstest_{COPIES}", 64, 8


def docker(*a, check=True):
    return subprocess.run(["docker", *a], check=check, capture_output=True, text=True).stdout


class Cql:
    """The few parts of Cassandra's native protocol v4 this test needs."""
    def __init__(self):
        self.s = socket.create_connection((HOST, 9042), timeout=30)
        op, b = self.call(1, struct.pack(">H", 1) + self.st("CQL_VERSION") + self.st("3.0.0"))
        if op != 2:
            sys.exit(f"Cassandra wants a login or refused: opcode {op} {b[:200]}")

    @staticmethod
    def st(x):
        return struct.pack(">H", len(x)) + x.encode()

    def recv(self, n):
        out = b""
        while len(out) < n:
            part = self.s.recv(n - len(out))
            if not part:
                raise OSError("connection closed")
            out += part
        return out

    def call(self, op, body):
        self.s.sendall(struct.pack(">BBhBI", 4, 0, 0, op, len(body)) + body)
        _, _, _, rop, n = struct.unpack(">BBhBI", self.recv(9))
        return rop, self.recv(n)

    def query(self, q, level=1):  # 1 = ONE, 5 = ALL
        q = q.encode()
        op, b = self.call(7, struct.pack(">I", len(q)) + q + struct.pack(">HB", level, 0))
        if op != 8:
            raise RuntimeError(b[4:300].decode(errors="replace"))
        if struct.unpack(">I", b[:4])[0] != 2:
            return []
        flags, cols = struct.unpack(">II", b[4:12])
        p = 12

        def skip(p):
            return p + 2 + struct.unpack(">H", b[p:p + 2])[0]
        if flags & 1:
            p = skip(skip(p))
        for _ in range(cols):
            if not flags & 1:
                p = skip(skip(p))
            p = skip(p) + 2
        n, p, rows = struct.unpack(">I", b[p:p + 4])[0], p + 4, []
        for _ in range(n):
            row = []
            for _ in range(cols):
                size = struct.unpack(">i", b[p:p + 4])[0]
                p += 4
                row.append(b[p:p + max(size, 0)])
                p += max(size, 0)
            rows.append(row)
        return rows


def ready():
    for _ in range(240):
        try:
            Cql().query("SELECT key FROM system.local")
            status = docker("exec", BOX, "nodetool", "status", check=False)
            if re.search(r"^UN ", status, re.M) and not re.search(r"^(D|U[^N])\S* +\d", status, re.M):
                return
        except (OSError, RuntimeError):
            pass
        time.sleep(1)
    sys.exit("Cassandra did not come back")


ready()
c = Cql()
print("save settings:", {a.decode(): v.decode() for a, v in c.query("SELECT name, value FROM system_views.settings")
                         if a.startswith(b"commitlog_sync") or a == b"commitlog_compression"})
c.query(f"CREATE KEYSPACE IF NOT EXISTS {KS} WITH replication = {{'class':'NetworkTopologyStrategy','replication_factor':{COPIES}}}")
c.query(f"CREATE TABLE IF NOT EXISTS {KS}.t (round int, k int, i int, PRIMARY KEY ((round, k), i))")
time.sleep(3)
failed = False
for r in range(ROUNDS):
    acked, end, dead, reasons = {}, time.time() + 6 + r * 0.037, threading.Event(), collections.Counter()

    def write(w):
        i, con = w, Cql()
        while not dead.is_set():
            try:
                con.query(f"INSERT INTO {KS}.t (round, k, i) VALUES ({r}, {i % KEYS}, {i})")
            except (OSError, RuntimeError) as e:
                reasons[str(e)[:60]] += 1
                return
            acked[i] = time.time()  # only counted once Cassandra said "saved"
            i += WRITERS
    ts = [threading.Thread(target=write, args=(w,)) for w in range(WRITERS)]
    [t.start() for t in ts]
    time.sleep(max(0, end - time.time()))
    if PAUSE is not None:
        dead.set()
        [t.join() for t in ts]
        time.sleep(PAUSE)
    if HOW == "none":
        dead.set()
    else:
        docker("kill", BOX) if HOW == "kill" else docker("stop", "-t", "120", BOX)
        dead.set()
    [t.join() for t in ts]
    if HOW != "none":
        docker("start", BOX)
    ready()
    c = Cql()
    there = {struct.unpack(">i", row[0])[0] for k in range(KEYS)
             for row in c.query(f"SELECT i FROM {KS}.t WHERE round = {r} AND k = {k}", 5)}
    gone = sorted(set(acked) - there)
    last = max(acked.values())
    owners = collections.Counter()
    for k in {i % KEYS for i in gone}:
        ends = docker("exec", BOX, "nodetool", "getendpoints", KS, "t", f"{r}:{k}").split()
        owners[",".join(ends)] += sum(1 for i in gone if i % KEYS == k)
    failed |= bool(gone)
    print(json.dumps({"copies": COPIES, "how": HOW, "pause": PAUSE, "round": r + 1, "confirmed": len(acked), "missing": len(gone),
                      "missing_ms_before_end": [round((last - acked[i]) * 1000) for i in (gone[:1] + gone[-1:])],
                      "oldest_missing_ms": max((round((last - acked[i]) * 1000) for i in gone), default=0),
                      "missing_rows_owned_by": owners, "writers_ended": reasons}), flush=True)
    time.sleep(5)
Cql().query(f"DROP KEYSPACE {KS}")
print("keyspace dropped;", "ROWS WERE LOST" if failed else "nothing lost")
