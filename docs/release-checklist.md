# Release checklist

What to update and test before a release of KairoX, the
[Events add-on](https://github.com/KairoX-DB/Kairox-Events) or the
[OPC UA connector](https://github.com/KairoX-DB/OPCUA-Connector), and what to
check afterwards. How the release build itself works is in
[releasing.md](https://github.com/KairoX-DB/KairoX/blob/main/docs/releasing.md).

**How to use it:** open an issue named `Release X.Y.Z`, paste the lists into it
and tick them there. Write "not needed" and why next to anything you skip.
When something goes wrong that no line here would have caught, add a line.

Order: 1 to 5 before publishing, 6 to publish, 7 the same day.

## 1. What is in the release

- [ ] Every pull request for this release is merged in all three repositories; none is left open by mistake
- [ ] List every new feature, setting, page and API since the last tag: `git log --oneline --first-parent vLAST..main`. The next sections go through this list
- [ ] Decide which of the three products get a new version, and which KairoX version the add-on and the connector need
- [ ] CI is green on `main` in each repository, on the exact commit to be released

## 2. Update for every new feature

Go through the list from section 1 and ask each question for each feature.

**App (UI)**

- [ ] It can be used and set from the web page, not only from the API or `kairox.toml`
- [ ] Fields that do not explain themselves have a **?** help with an example and a link to the docs (`frontend/src/help/topics.tsx`)
- [ ] Looked at in a browser: light and dark, a narrow window, as an administrator and as a user who may only read, and with nothing saved yet
- [ ] Problems show a clear message: wrong input, add-on not installed, database down

**API**

- [ ] It is in `docs/openapi.json`, and the UI types are made again with `npm run gen:api` in `frontend/`
- [ ] Access rules, API keys, the audit log and electronic signatures cover it
- [ ] Clients written for the last version still work, or the release notes say what changes

**MCP server and AI skill**

- [ ] An AI assistant can read the new data: a tool in `crates/kairox-api/src/mcp/` covers it, or the reason not to is written in the pull request
- [ ] Tool descriptions match what the API does now
- [ ] `website/public/skills/kairox/SKILL.md` and the [AI assistants guide](https://github.com/KairoX-DB/KairoX/blob/main/website/src/content/docs/connectors/ai-assistants.md) name the new tools
- [ ] Asked a real assistant one question for each new feature, and the answer was right

**Add-on and connectors**

- [ ] Events add-on: works with this KairoX and with the one before it
- [ ] OPC UA connector: the same
- [ ] Grafana connector: queries and the health check still work; new query options are offered or noted as missing

**Install and upgrade**

- [ ] New settings are in `deploy/config/kairox.toml` with a safe default, and in the [settings reference](https://github.com/KairoX-DB/KairoX/blob/main/website/src/content/docs/reference/configuration.md)
- [ ] The Compose file, Helm chart and systemd unit still fit

## 3. Update the docs and the website

- [ ] A guide page with an example and a current screenshot for each new feature, and a menu entry in `website/astro.config.mjs`
- [ ] `docs/features.md`, `docs/roadmap.md` and the website's features and roadmap pages say the same
- [ ] Home page and README show what is new; names follow "KairoX Historian"
- [ ] A test report for every new test, with hardware, steps, result and limits, so that others can repeat it. The script is in `tests/bench/`, its output in `tests/bench/results/`
- [ ] Speed numbers on the home page and README come from a report, and say which version they are from
- [ ] `CHANGELOG.md`: the `[Unreleased]` items are moved under `## [X.Y.Z] - YYYY-MM-DD`
- [ ] Notes that will be out of date are found, and a pull request that changes them is ready to merge right after publishing:
      `grep -rniE "next releases?|no release yet" README.md website/src`, and the same in the other repositories
- [ ] `npm run build` in `website/` passes

## 4. Tests to run

Use the exact commits to be released. Crash tests need a throwaway setup, never
a server with data someone needs. On shared test servers, ask first and run one
test at a time.

**Always**

- [ ] All automated tests, with a real Cassandra, and the evidence folder
  - Run: `KAIROX_TEST_CASSANDRA=127.0.0.1:9042 scripts/validation/evidence.sh evidence/vX.Y.Z`
  - Right when: no test fails, and none was skipped for want of Cassandra
- [ ] UI
  - Run: in `frontend/`: `npm run lint && npm test && npm run build`
  - Right when: all pass
- [ ] Requirements and their tests
  - Run: Add rows for new features to `docs/validation/requirements.md`, then `python3 scripts/validation/trace.py --check > docs/validation/traceability.md`
  - Right when: no missing test; the new matrix is committed
- [ ] **Integrity:** everything at once while parts are killed
  - Run: `tests/bench/everything_together.py`, on one server and on a cluster
  - Right when: no reading, roll-up value, event or alarm step is missing, doubled or wrong
- [ ] **Integrity:** arrays, mixed and locked metrics while parts are killed
  - Run: `tests/bench/types_together.py`
  - Right when: no value missing or wrong; roll-ups, compression, export, import and delete are right
- [ ] **Integrity:** a corrected reading keeps its newest value
  - Run: `tests/bench/newest_value.py`, also with `--falling`
  - Right when: every reading has the newest value
- [ ] Upgrade one server
  - Run: Install the last release, fill it, install the new build over it
  - Right when: readings, users, keys, rules, schedules and settings are all there
- [ ] Upgrade a cluster, one server after the other, while readings arrive
  - Run: The same with two or more servers
  - Right when: nothing missing
- [ ] Events add-on
  - Run: `scripts/kill-test.py` and `scripts/confirmed-loss-test.py` in Kairox-Events (CI runs both)
  - Right when: every confirmed event is there exactly once
- [ ] OPC UA connector
  - Run: `scripts/alarm-test.py --kairox URL --key KEY` in OPCUA-Connector, with the simulator
  - Right when: every alarm step arrived; open alarms match the server's

**When that part changed**

- [ ] Write-ahead log, flushing, Cassandra writes: `tests/bench/cassandra_crash.py`, `tests/bench/power_cut.py`
- [ ] Roll-ups: `tests/bench/late_rollups.py`
- [ ] Deletes, metric index: `tests/bench/deleted_metric.py` on a cluster
- [ ] Value types, mixed versions in a cluster: `tests/bench/data_types.py`
- [ ] Queries, compression, Beast mode: `tests/bench/beast_mode.py`, compared with the last release
- [ ] Write speed: `kairox-loadgen` (`tools/loadgen`), last release and new build on the same machine, several runs each
- [ ] Cluster, replication, joining: `tools/cluster-test/run.py ... phase4` on real servers ([how](https://github.com/KairoX-DB/KairoX/blob/main/tools/cluster-test/README.md))
- [ ] Export, import, gRPC of events: `tests/bench/events_extra.py`
- [ ] Events add-on storage: `scripts/lost-disk-test.py`, and the **Full-day test** workflow in Kairox-Events
- [ ] KairosDB compatibility: The **Golden** workflow

## 5. Security

- [ ] Open Dependabot and CodeQL alerts are fixed, or there is a written reason why they can wait
- [ ] `cargo deny check` passes; `npm audit` in `frontend/` and `website/` shows nothing serious
- [ ] New API routes were tried without sign-in, with a read-only user and with a key for other metrics
- [ ] Fixed security problems are in the release notes, without steps to abuse them

## 6. Publish

- [ ] Release notes written and read by a second pair of eyes: new, fixed, before you upgrade (cluster order, going back), test reports, thanks to contributors
- [ ] Publish in this order, waiting for each build to finish: Events add-on, KairoX, OPC UA connector
- [ ] Every release has all its files, for Intel/AMD and ARM, each with a `.sha256`
- [ ] Container packages can be downloaded without signing in. A new package starts as private. Each line must print a digest, on a computer where Docker is not signed in:
      ```sh
      docker buildx imagetools inspect ghcr.io/kairox-db/kairox:X.Y.Z
      docker buildx imagetools inspect ghcr.io/kairox-db/kairox-events:X.Y.Z
      ```
- [ ] Merge the pull request that removes the "next release" notes

## 7. Check what was published

Use the files from GitHub, not a local build.

- [ ] KairoX zip on a fresh server: installs, sign-in works, a reading can be written and read back, the version is right
- [ ] The same zip over the previous release: everything is kept
- [ ] The **Install** button on the Add-on page downloads and starts the Events add-on
- [ ] OPC UA connector zip installs and records readings and alarms from the simulator
- [ ] A short run of `everything_together.py` on these versions, with one crash
- [ ] ARM files: run on an ARM server. If only looked into, say so
- [ ] No source code, UI source maps, `.git` folder, keys or passwords in the zips and image layers
- [ ] The evidence folder is zipped and attached to the KairoX release
- [ ] The website is live with the new texts: home page, new guides, test reports, download page
- [ ] Finished issues are closed with a link to the release, and people who asked for something get an answer
- [ ] Announcement ready if one is wanted (posts are only sent after approval)
