#!/usr/bin/env bash
# Release test evidence: run the automated tests and keep their raw output,
# with the traceability matrix filled in from the results.
#
#   KAIROX_TEST_CASSANDRA=host:9042 scripts/validation/evidence.sh [out-dir]
#
# Writes <out-dir> (default evidence/<git describe>-<UTC date>/):
#   manifest.txt        commit, tree state, tool versions, host, start/end time
#   cargo-test.txt      cargo test --workspace --no-fail-fast (all Rust tests,
#                       including golden, fuzz and Cassandra tests)
#   frontend-test.txt   npm test in frontend/ (vitest)
#   cargo-deny.txt      cargo deny check (if cargo-deny is installed)
#   traceability.md     docs/validation/requirements.md with each test's result
#   SHA256SUMS          checksums of the files above
# Add iq-*.txt and oq-*.txt from the test servers to the folder, then run
#   python3 scripts/validation/trace.py --results <out-dir>/*.txt > <out-dir>/traceability.md
# again so the IQ/OQ steps are filled in too.
set -uo pipefail
cd "$(dirname "$0")/../.."

out=${1:-evidence/$(git describe --tags --always --dirty)-$(date -u +%Y%m%dT%H%M%SZ)}
mkdir -p "$out"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0

{
  echo "commit: $(git rev-parse HEAD)"
  echo "describe: $(git describe --tags --always --dirty)"
  echo "tree: $(git status --porcelain | wc -l) changed files"
  echo "host: $(uname -srm)"
  echo "rustc: $(rustc --version)"
  echo "cargo: $(cargo --version)"
  echo "node: $(node --version 2>/dev/null || echo none)"
  echo "cassandra: ${KAIROX_TEST_CASSANDRA:-not set (Cassandra tests skip themselves)}"
  echo "start: $(date -u +%FT%TZ)"
} > "$out/manifest.txt"

status=0
cargo test --workspace --no-fail-fast --locked 2>&1 | tee "$out/cargo-test.txt" | grep -E '^test result|FAILED|panicked' || true
grep -q 'FAILED\|error: test failed' "$out/cargo-test.txt" && status=1

if [[ -d frontend/node_modules ]]; then
  (cd frontend && npx vitest run --reporter verbose) > "$out/frontend-test.txt" 2>&1 || status=1
else
  echo "frontend/node_modules missing: run npm ci in frontend/" > "$out/frontend-test.txt"
fi

if command -v cargo-deny >/dev/null 2>&1; then
  cargo deny --locked check > "$out/cargo-deny.txt" 2>&1 || status=1
else
  echo "cargo-deny not installed" > "$out/cargo-deny.txt"
fi

python3 scripts/validation/trace.py --results "$out"/*.txt --title "Traceability matrix with results" \
  > "$out/traceability.md" || status=1
echo "end: $(date -u +%FT%TZ)" >> "$out/manifest.txt"
echo "result: $([[ $status == 0 ]] && echo PASSED || echo FAILED)" >> "$out/manifest.txt"
(cd "$out" && sha256sum -- *.txt *.md > SHA256SUMS)
echo "evidence in $out: $(tail -1 "$out/manifest.txt")"
exit $status
