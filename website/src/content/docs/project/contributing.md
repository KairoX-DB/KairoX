---
title: Contributing
description: How to build, test and propose changes to KairoX.
---

KairoX is developed in the open at
[github.com/KairoX-DB/KairoX](https://github.com/KairoX-DB/KairoX). Issues, ideas
and pull requests are welcome.

## Getting set up

Follow [Build from source](../../install/from-source/). WSL2 with Ubuntu is
a good choice on Windows: it matches production and CI.

## Before you open a pull request

```sh
cargo fmt --all
cargo clippy --workspace --all-targets
cargo test --workspace
cd frontend && npm run build
```

CI runs the same checks on Ubuntu, plus `cargo-deny` for licenses and
advisories, Cassandra 5.0.7 integration tests and a Docker build.

## Ground rules

- Keep KairosDB compatibility. Behaviour changes that affect the API need a
  golden test against KairosDB 1.3.
- Only `kairox-storage-*` crates talk to a database.
- Parsers stay pure functions.
- Significant design choices get an ADR in `docs/adr` (copy
  `0000-template.md`).
- Dependencies must pass `deny.toml` (license allow-list and advisories).

## Working on this website

The site lives in `website/` and is built with Astro Starlight.

```sh
cd website
npm ci
npm run dev        # http://localhost:4321/KairoX/
npm run build      # output in website/dist
```

Pages are Markdown or MDX files in `website/src/content/docs/`. The landing
page is `website/src/pages/index.astro`. Pushing to `main` deploys the site to
GitHub Pages.
