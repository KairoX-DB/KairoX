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
