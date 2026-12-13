#!/usr/bin/env bash
# Stamp a release version (the git tag without the leading v) into the
# workspace Cargo.toml, Cargo.lock and frontend/package.json.
#   scripts/release/set-version.sh 0.3.0
set -euo pipefail
V="${1:?version, e.g. 0.3.0}"; V="${V#v}"
[[ "$V" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || { echo "not a semantic version: $V" >&2; exit 1; }
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"; cd "$ROOT"
# Only the version line under [workspace.package].
awk -v v="$V" '
  /^\[/ { sect = $0 }
  sect == "[workspace.package]" && /^version = "/ { print "version = \"" v "\""; next }
  { print }' Cargo.toml > Cargo.toml.tmp && mv Cargo.toml.tmp Cargo.toml
grep -q "^version = \"$V\"" Cargo.toml || { echo "could not set the version in Cargo.toml" >&2; exit 1; }
cargo update --workspace --quiet            # rewrites only the workspace crates' versions in Cargo.lock
sed -i -E "0,/\"version\": \"[^\"]*\"/s//\"version\": \"$V\"/" frontend/package.json
(cd frontend && npm version "$V" --no-git-tag-version --allow-same-version >/dev/null 2>&1) || true
echo "version set to $V"
