#!/usr/bin/env bash
# Decide which CI jobs a change needs. Reads changed file paths on stdin, one
# per line, and prints rust=, frontend= and docker= lines (true or false).
#
#   git diff --name-only --no-renames origin/main...HEAD | scripts/ci/changed-areas.sh
#
# The first matching pattern wins. A path that matches nothing runs every job,
# so a new folder is tested until someone adds it here.
set -euo pipefail
rust=false; frontend=false; docker=false

while IFS= read -r path; do
  case "$path" in
    "") ;;

    # The CI definition itself: run everything.
    .github/workflows/ci.yml|scripts/ci/*) rust=true; frontend=true; docker=true ;;

    # Read by tests: the API description, and the pages the "?" help links to.
    docs/openapi.json) rust=true ;;
    website/src/content/docs/*) frontend=true ;;

    # Text, the website, and tools no CI job uses.
    *.md|LICENSE|docs/*|website/*|.github/*|.editorconfig|.gitattributes|.gitignore) ;;
    scripts/*|deploy/bundle/*|deploy/helm/*|deploy/systemd/*|deploy/test-server/*|deploy/docker-compose.yml) ;;
    tools/cluster-test/*|tests/bench/*|tests/sample-data/*|tests/golden/docker/*|tests/golden/record*) ;;
    benches/target/*) ;;

    # Built into the image. The frontend job already runs the same UI build,
    # so only its package files need the image build as well.
    frontend/package.json|frontend/package-lock.json) frontend=true; docker=true ;;
    frontend/*) frontend=true ;;
    deploy/docker/*|.dockerignore) docker=true ;;
    Cargo.lock|Cargo.toml|*/Cargo.toml|rust-toolchain.toml|crates/*|proto/*|deploy/config/*) rust=true; docker=true ;;

    # Rust code and settings that never reach the image.
    tests/*|benches/*|tools/loadgen/*|rustfmt.toml|deny.toml) rust=true ;;

    *) echo "No rule for $path: running every job" >&2; rust=true; frontend=true; docker=true ;;
  esac
done

echo "rust=$rust"
echo "frontend=$frontend"
echo "docker=$docker"
