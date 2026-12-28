# Security review documents

IEC 62443 SL2 readiness review (phase 4):

- [threat-model.md](threat-model.md): assets, data flows, trust boundaries,
  STRIDE per element, and what this review fixed.
- [iec62443-4-2-sl2.md](iec62443-4-2-sl2.md): IEC 62443-4-2 component
  requirements at SL2 mapped to KairoX, open gaps, cargo-deny results.
- [hardening.md](hardening.md): the operator checklist (also on the website
  under Security > Hardening).

Fuzz-style tests for untrusted input are in `tests/fuzz/fuzz.rs`:

```sh
cargo test -p kairox-integration-tests --test fuzz            # 256 cases each, seconds
PROPTEST_CASES=20000 cargo test -p kairox-integration-tests --test fuzz   # longer run
```

Supply chain: `cargo deny check` (configuration in `deny.toml`, run in CI).

## Security audit reports

Every audit has a report on the website, under Security > Audit reports; the
files are in [website/src/content/docs/security/audits/](../../website/src/content/docs/security/audits/index.md).
To add one:

1. Name the file `YYYY-MM-DD-<scope>.md`, and add a row to `index.md`.
2. Say what was audited (commit and versions), each test performed with its
   result, the findings with their fixes, and what was not tested.
3. This repository is public. Merge a report on holes in released versions only
   together with the fixes, shortly before the release that has them, and leave
   out steps that would help an attacker.
