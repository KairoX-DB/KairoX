# Validation package

For sites that validate computerised systems (GAMP 5, 21 CFR Part 11,
EU GMP Annex 11) or need test evidence for an IEC 62443 assessment. It
gives the supplier part: what KairoX is required to do, which automated
test proves each requirement, the evidence of each release, and scripts
for installation and operational qualification on your own servers. Your
validation plan, risk assessment, user requirements and PQ stay yours.

| File | What it is |
|---|---|
| [requirements.md](requirements.md) | Requirements with stable IDs (`KX-ING-01`, ...), risk and the tests that verify them |
| [traceability.md](traceability.md) | Requirement -> test matrix, generated from the test names (no results) |
| [`scripts/validation/trace.py`](../../scripts/validation/trace.py) | Generates the matrix; with test output, fills in each result |
| [`scripts/validation/iq.sh`](../../scripts/validation/iq.sh) | IQ: checks an installed server (binary checksum, version, config, service, file modes, health, TLS certificate, clock) |
| [`scripts/validation/oq.py`](../../scripts/validation/oq.py) | OQ: exercises a running server (sign-in, refused anonymous and wrong-password access, security headers, write, invalid write, read back, aggregation, delete, audit event, electronic signature) |
| [`scripts/validation/evidence.sh`](../../scripts/validation/evidence.sh) | Runs all automated tests and writes a dated evidence folder |
| [../security/](../security/README.md) | Threat model, IEC 62443-4-2 mapping, hardening guide |

## How requirements are traced

Every requirement row in `requirements.md` names test functions in
backticks. `trace.py` finds them in the source tree (`#[test]`,
`#[tokio::test]`, proptest) and fails with `--check` when a named test does
not exist, so renaming a test without updating the requirement is caught:

```sh
python3 scripts/validation/trace.py --check > docs/validation/traceability.md
```

Run this after changing tests or requirements and commit the result.
To add a requirement: add a row with the next free ID, name the tests
(write them first if they do not exist), regenerate.

## How release test evidence is produced

1. **Every commit** (CI, `.github/workflows/ci.yml`): build, clippy,
   all Rust tests (unit, API, golden cases recorded from KairosDB 1.3,
   fuzz-style property tests, WAL recovery, auth, signatures), then the
   storage and API tests again against a Cassandra 5.0.7 service container, frontend type check and tests, `cargo deny`.
   A red CI blocks a release (docs/releasing.md step 1).
2. **Each release** (`.github/workflows/release.yml`): builds the archives
   and images, installs each bundle on a clean runner and runs the smoke
   test (health, admin login, write and read back, upgrade); publishes
   `.sha256` files with every archive.
3. **Evidence folder** for the release: on a machine with Docker or a test
   Cassandra, at the release tag:

   ```sh
   VERSION=<version>          # the release under test, without the v
   git checkout v$VERSION
   KAIROX_TEST_CASSANDRA=127.0.0.1:9042 scripts/validation/evidence.sh evidence/v$VERSION
   ```

   It keeps the raw output of every test run (`cargo-test.txt`,
   `frontend-test.txt`, `cargo-deny.txt`), a manifest (commit, tool
   versions, host, times), `traceability.md` with every requirement's
   result, and `SHA256SUMS` over the files. Attach the folder (zipped) to
   the GitHub release. Without `KAIROX_TEST_CASSANDRA` the Cassandra tests
   skip themselves and the matrix shows them as passed without Cassandra:
   set it for release evidence.
4. **Monthly** (`golden.yml`): golden cases are re-recorded from a real
   KairosDB 1.3 and replayed, so drift in either is seen.

## IQ and OQ on your servers

On the server, after installing (as root or the kairox user):

```sh
VERSION=<version>             # the version your IQ protocol specifies
scripts/validation/iq.sh --expect-version $VERSION --sha256-file kairox-$VERSION-linux-amd64.zip.sha256 \
  | tee iq-$(hostname)-$(date +%F).txt
```

From a client, with a test user that is an administrator (create
`oq-tester` with a full name; the OQ writes and deletes one metric
`oq.<timestamp>`):

```sh
OQ_PASSWORD='...' python3 scripts/validation/oq.py --url https://historian-test:8080 \
  --user oq-tester --cacert ca.pem | tee oq-$(date +%F).txt
```

Turn on **Settings > Electronic signatures > Sign deletions** before the OQ
run to include the signature steps (`oq:signature-required`,
`oq:signature`); otherwise they are skipped and say so.

Both print `PASS|FAIL|SKIP <step>: detail` lines and exit non-zero on a
failure; signed and dated printouts or the saved files are the executed
protocol. Feed them to the matrix to tie the steps to requirements:

```sh
python3 scripts/validation/trace.py --results evidence/v$VERSION/*.txt iq-*.txt oq-*.txt > traceability-site.md
```

Needs only `bash`, `curl`, `openssl`, `python3` (standard library), which
the supported Linux distributions ship.

## Known gaps

- Account lockout, login banner and API key expiry are not built yet
  (IEC 62443 mapping G1 to G3); sites that need them use compensating
  controls such as network access restrictions.
- Electronic signature settings are per node: set them on every node.
- The audit log is the record of signatures; a Cassandra superuser can
  delete rows (seal shows edits, not deletions). Restrict Cassandra roles
  (hardening guide H7).
