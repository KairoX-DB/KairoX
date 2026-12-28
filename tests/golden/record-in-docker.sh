#!/usr/bin/env bash
# Re-record the golden cases from a real KairosDB 1.3.0 running in Docker.
#
#   tests/golden/record-in-docker.sh          # re-record tests/golden/cases
#   tests/golden/record-in-docker.sh --check  # re-record, then replay against KairoX
#
# Needs Docker and python3. The container is removed afterwards.
set -euo pipefail
cd "$(dirname "$0")/../.."

image=kairox-golden-kairosdb:1.3.0
name=kairox-golden-$$
port=${KAIROSDB_PORT:-18080}

docker build -q -t "$image" tests/golden/docker >/dev/null
docker run -d --rm --name "$name" -p "127.0.0.1:${port}:18080" "$image" >/dev/null
trap 'docker rm -f "$name" >/dev/null 2>&1 || true' EXIT

echo "waiting for KairosDB on port ${port}..."
for _ in $(seq 1 90); do
  if curl -fsS "http://127.0.0.1:${port}/api/v1/version" >/dev/null 2>&1; then break; fi
  sleep 2
done
curl -fsS "http://127.0.0.1:${port}/api/v1/version"
echo

python3 tests/golden/record.py "http://127.0.0.1:${port}"

if [[ "${1:-}" == "--check" ]]; then
  # KairoX must still match what KairosDB answers today. The recorded
  # files may differ in the order of equal-timestamp points from other
  # series (undefined in KairosDB); golden.rs compares those as a set.
  git diff --stat -- tests/golden/cases || true
  cargo test --locked -p kairox-integration-tests --test golden
fi
