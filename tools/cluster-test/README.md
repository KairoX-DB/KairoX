# Multi-server cluster tests

`run.py` drives the tests of [docs/testing/cluster-test-plan.md](../../docs/testing/cluster-test-plan.md)
on real servers over SSH. Python 3.10+, standard library only. It runs on
your machine; nothing is installed on the servers except a copy of
`kairox-loadgen` on the first one.

## Phase 4 suite on bundle servers (one command)

For servers installed with the bundle (`deploy/bundle/install.sh`: one `kairox`
and one `cassandra` container each, already joined in one cluster):

```sh
cargo build --release -p kairox-loadgen
python3 tools/cluster-test/run.py --servers 10.0.0.11,10.0.0.12,10.0.0.13,10.0.0.14 \
    --ssh-key ~/.ssh/id_ed25519 phase4
```

It runs unattended, about 50 minutes, in this order:

| Test | What | Pass when |
|---|---|---|
| P8 | `scripts/validation/iq.sh` on each server (binary copied out of the container; config and data folder read from the install: `KAIROX_CONFIG_DIR` in `/opt/kairox/.env`, `data_dir` in that config, and the host folder mounted there) and `scripts/validation/oq.py` against each | both exit 0 everywhere |
| P6 | Set `security.signatures.deletes` on the first server; an unsigned delete on every server | 428 everywhere within 60 s; the setting is reset afterwards |
| P4 | `db_snapshot` on the first server, download from the second, upload and restore into a fresh keyspace on a throwaway KairoX container (port 18080 on the first server) | SHA-256 of the download matches; point counts match |
| P2 | Stop every Cassandra container for 60 s under load (30,000 points/s) | every query during the outage answers 200 with `X-KairoX-Partial: storage-unavailable`; loadgen's ledger verifies; same count through every server |
| T13 | Gate: 280,000 points/s for 30 min through all servers but the last; `docker kill` of the last kairox at minute 10, started again when the load ends. The loadgens run detached on the first server (`setsid nohup`, output in `~/kx-cluster-test/gate_*.log`, exit code in `gate_*.rc`); the kill and restart follow the server's clock, so a dropped SSH session changes nothing | ledger verifies (no lost or doubled points); at least 95% of the target rate; every write-ahead backlog back to 0 within `--max-drain` after the load (the drain time is in the summary) |

Results go to `cluster-test-results/<time>/` (or `--out DIR`):

- `summary.txt`: one line per test, `PASS|FAIL <test> (<seconds> s): <key numbers>`,
  written after each test, so it is there even if the run is stopped;
- `<test>.log`: loadgen output, what each server answered, iq/oq output;
- `results.json`: the measurements.

Exit code 1 if a test failed. Afterwards every container is started again,
the signature setting is reset, and the throwaway restore container, its
folder (`/var/tmp/kx-p4-restore`) and its keyspaces are removed, also when a
test fails. Load test metrics (`p2_*`, `p4_*`, `gate_*`) stay in the
database.

Options:

| Option | Default | |
|---|---|---|
| `--servers` | | comma-separated addresses; the cluster node ids are read from each server |
| `--ssh-key` | | private key for SSH |
| `--user` | `root` | SSH user; other users need `sudo` without a password (docker, credentials file) |
| `--port` | `8080` | KairoX HTTP port |
| `--password-file` | `admin_password` in `/etc/kairox/credentials.txt` on the first server | admin password |
| `--loadgen` | `target/release/kairox-loadgen` | copied to the first server |
| `--out` | `cluster-test-results/<time>` | result folder |
| `--rf` | `2` | copies of every point (replication factor): set on the cluster's keyspace before the tests (Cluster → Storage) in bundle mode, on the test keyspace in own-process mode |
| `--max-drain` | `900` | T13: most seconds from the end of the load until every write-ahead backlog is 0 |

Run single tests by name instead of `phase4` (`P2 P6`). Environment:
`KX_GATE_SECS`, `KX_GATE_RATE`, `KX_GATE_MIN` (share of the rate, 0.95)
shorten or lower T13 on small machines; `KX_P2_RATE`; `KX_P4_PORT` (18080).
The loadgen on the first server uses the installer's API key
(`api_key` in the credentials file) when the access mode needs one.

Servers need `docker`, `bash`, `curl` and `python3` (for `iq.sh`); your
machine needs `ssh`/`scp` and must reach port 8080 (and 18080 on the first
server for P4).

## Own-process mode (phase 3)

The phase 3 tests copy a build to the servers and start their own KairoX
processes, configured by a `hosts.json` (format in the header of `run.py`):

```sh
python3 tools/cluster-test/run.py hosts.json setup
python3 tools/cluster-test/run.py hosts.json all
python3 tools/cluster-test/run.py hosts.json teardown
```

## Unit tests

```sh
python3 -m unittest discover -s tools/cluster-test -p 'test_*.py'
```

They check argument parsing, the summary file and the commands built; they
never contact a server.
