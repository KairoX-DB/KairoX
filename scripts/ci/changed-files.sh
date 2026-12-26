#!/usr/bin/env bash
# For GitHub Actions: print the files a pull request or push changed, one per
# line. Fails when there is nothing to compare with (a manual or scheduled
# run); the caller then runs everything. Needs EVENT (github.event_name),
# BEFORE (github.event.before) and a checkout with fetch-depth 2.
set -euo pipefail
case "${EVENT:?}" in
  # Checked out as a merge commit, whose first parent is the target branch.
  pull_request) base=$(git rev-parse HEAD^1) ;;
  push) git fetch --quiet --depth=1 origin "$BEFORE" || exit 1; base="$BEFORE" ;;
  *) echo "Nothing to compare with on $EVENT" >&2; exit 1 ;;
esac
git -c core.quotePath=false diff --name-only --no-renames "$base" HEAD
