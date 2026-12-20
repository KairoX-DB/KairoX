---
title: Releases and versioning
description: How KairoX versions, tags and publishes releases.
---

KairoX follows [Semantic Versioning](https://semver.org/). Until 1.0, minor
versions may break compatibility. Changes are recorded in the
[CHANGELOG](https://github.com/bisudw/KairoX/blob/main/CHANGELOG.md) in
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) format.

| Version | Content |
|---|---|
| `0.1.x` | Phase 0 foundations (developer previews) |
| `0.2.x` to `0.9.x` | Phase 1 and 2 milestones |
| `1.0.0` | Phase 2 gate: full KairosDB 1.3 parity |

Pre-releases use `-alpha.N`, `-beta.N` and `-rc.N`.

## What a release publishes

Pushing a tag `vX.Y.Z` runs the release workflow, which:

1. Checks that the tag matches the version in `Cargo.toml`
2. Builds the web UI and the `kairox` binary for x86_64 and aarch64 Linux
3. Packages `kairox-<version>-<target>.tar.gz` with the UI, default config,
   systemd unit and docs, plus SHA-256 checksums
4. Pushes `ghcr.io/kairox-db/kairox:<version>` (and `latest` for stable releases)
5. Creates the GitHub Release with that version's CHANGELOG section as notes

## Where planning lives

| What | Where |
|---|---|
| Phases | GitHub [milestones](https://github.com/bisudw/KairoX/milestones) |
| Work items | GitHub [issues](https://github.com/bisudw/KairoX/issues), labelled `phase-N` and `area:*` |
| Board | GitHub Projects: "KairoX Roadmap" |
| What changed | CHANGELOG and GitHub Releases |
