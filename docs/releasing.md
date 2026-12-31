# Releasing KairoX

## Versions

[Semantic Versioning](https://semver.org/). Until 1.0, minor versions may
break compatibility. Planned line-up:

| Version | Content |
|---|---|
| `0.1.x` | Phase 0 foundations (developer previews) |
| `0.2.x` to `0.9.x` | Phase 1 and 2 milestones |
| `1.0.0` | Phase 2 gate: full KairosDB 1.3 parity |

Pre-releases use `-alpha.N`, `-beta.N`, `-rc.N` (e.g. `v0.2.0-rc.1`) and are
marked as pre-releases on GitHub automatically.

## Where planning lives on GitHub

| What | Where |
|---|---|
| Development plan | [docs/plan.md](plan.md) |
| Feature status | [docs/features.md](features.md) |
| Phases | GitHub **Milestones** (`Phase 0: Foundations` ... `Phase 4: Hardening`, `Connectors`) |
| Work items | GitHub **Issues**, labelled `phase-N` and `area:*` |
| Board | GitHub **Projects**: "KairoX Roadmap" |
| What changed | [CHANGELOG.md](../CHANGELOG.md) and GitHub **Releases** |

Milestones, labels, issues and the board are created from
`.github/planning/backlog.json` by:

```sh
gh auth login --scopes project        # once
node scripts/github/seed-planning.mjs # safe to re-run
```

## Cutting a release

The git tag is the version. Nothing in the repository needs a version bump,
the README and website included (their commands look up the latest release):
the release workflow stamps the tag's version into `Cargo.toml`,
`Cargo.lock` and `frontend/package.json` before it builds.

1. Go through the [release checklist](release-checklist.md): what to update
   (UI, API, MCP server, docs, website, test reports) and which tests to run.
   `main` must be green in CI.
2. Move the `[Unreleased]` items in `CHANGELOG.md` under
   `## [0.3.0] - YYYY-MM-DD` and merge that.
3. Publish a GitHub Release from `main` with a new tag `v0.3.0`
   (Releases > Draft a new release > choose a tag > Publish), or:
   ```sh
   gh release create v0.3.0 --target main --generate-notes
   ```
   A tag with a suffix (`v0.3.0-rc.1`) should be marked as a pre-release.
4. Publishing starts the [release workflow](../.github/workflows/release.yml), which:
   - stamps the version from the tag,
   - builds the Docker image natively on an amd64 and an arm64 runner,
   - packages the one-step install bundles `kairox-<version>-linux-<arch>.zip`
     (and `.tar.gz`): the image as a tar, the Compose file, `install.sh`,
     `uninstall.sh`, `kairoxctl` and the default config,
   - installs each bundle on its runner and checks it (`scripts/release/smoke-test.sh`):
     health, admin login, a write and a read back, and a second install as an upgrade,
   - pushes `ghcr.io/kairox-db/kairox:<version>` (multi-arch; plus `<major>.<minor>`
     and `latest` for non-pre-releases),
   - attaches every file and its `.sha256` to the release.

   Pushing a tag without a release does nothing. To rebuild an existing
   release, run the workflow by hand (Actions > Release > Run workflow) with its tag.
5. Check the published files with [section 7 of the checklist](release-checklist.md#7-check-what-was-published).
6. Close the milestone if the release finishes a phase.

## Checks on pull requests

The [CI workflow](../.github/workflows/ci.yml) looks at the changed files and
runs only the jobs they affect; the rules are in
[`scripts/ci/changed-areas.sh`](../scripts/ci/changed-areas.sh). A change to
the website, docs or README runs no Rust, Cassandra or Docker build.

The two slow release builds, the Docker image and the benchmarks, do not run on
pull requests. They run on main after the merge, so check that the CI run on
main is green before publishing a release. To run every job on a branch before
merging, use Actions > CI > Run workflow and pick the branch.

Pull requests that change the installer, the Dockerfile, the default config,
`scripts/release/` or the release workflows also run the [install bundle workflow](../.github/workflows/bundle.yml):
shellcheck, then a full bundle build and install on the runner. Nothing is
published from a pull request.

## Building a bundle by hand

With a KairoX image already in the local Docker:

```sh
scripts/release/build-bundle.sh 0.3.0 amd64 kairox:0.3.0 dist
scripts/release/smoke-test.sh dist/kairox-0.3.0-linux-amd64.zip 0.3.0
```
