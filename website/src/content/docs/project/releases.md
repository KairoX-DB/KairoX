---
title: Releases and versioning
description: How KairoX versions, tags and publishes releases.
---

KairoX follows [Semantic Versioning](https://semver.org/). Until 1.0, minor
versions may break compatibility. Changes are recorded in the
[CHANGELOG](https://github.com/KairoX-DB/KairoX/blob/main/CHANGELOG.md) in
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) format.

| Version | Content |
|---|---|
| `0.1.x` | Phase 0 foundations (developer previews) |
| `0.2.x` to `0.9.x` | Phase 1 and 2 milestones |
| `1.0.0` | Phase 2 gate: full KairosDB 1.3 parity |

Pre-releases use `-alpha.N`, `-beta.N` and `-rc.N`.

## What a release publishes

Publishing a GitHub Release `vX.Y.Z` runs the release workflow, which:

1. Stamps the tag's version into the program and the image
2. Builds the Docker image natively for amd64 and arm64
3. Packages the install bundles `kairox-<version>-linux-<arch>.zip` (and
   `.tar.gz`): the image as a tar, the Compose file and the installer, plus
   SHA-256 checksums, and test-installs each one
4. Pushes `ghcr.io/kairox-db/kairox:<version>` (and `latest` for stable releases)
5. Attaches the bundles and checksums to the release

## Where planning lives

| What | Where |
|---|---|
| Phases | GitHub [milestones](https://github.com/KairoX-DB/KairoX/milestones) |
| Work items | GitHub [issues](https://github.com/KairoX-DB/KairoX/issues), labelled `phase-N` and `area:*` |
| Board | GitHub Projects: "KairoX Roadmap" |
| What changed | CHANGELOG and GitHub Releases |
