# Contributing to MangoGreen Downloader

## Before you write code

The scope is deliberately narrow: **it downloads well, and stops once the file is written.**

- **Welcome:** features that improve the download itself, such as supported sites, the queue,
  the web page and the extension.
- **Out of scope:** managing files after they exist, such as tag editors, lookups against
  metadata services and library organization. Dedicated tools do this properly (beets,
  MusicBrainz Picard, Lidarr).

The full policy is in [AGENTS.md](AGENTS.md#project-scope--read-this-before-planning-a-feature).
For a change that isn't obvious, open an issue about the approach first. Keep a pull request
minimal: one feature, with a sensible default rather than a new setting where possible.

Every merge to `master` is published as the Docker image, so a pull request must be release-ready exactly as merged.

## Building and running locally

- **With Docker:** `./mangogreen setup` builds and starts your changes.
- **Without Docker:** see [rust-engine/README.md](rust-engine/README.md). You need Rust, a C
  compiler and `make`.
- **Extension:** see [extension-firefox/README.md](extension-firefox/README.md).
- **A new site:** see [crates/extractor/README.md](crates/extractor/README.md).

## Checks

CI runs these on every pull request:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
node --test extension-firefox/tests/*.test.cjs
```

After changing the Docker image, `compose.yaml` or `mangogreen`, run these yourself too:

```bash
./mangogreen setup && ./mangogreen doctor
rust-engine/docker-check.sh
```

## Documentation

- **[README.md](README.md)** — the user guide: installing with Docker, use, settings and
  troubleshooting. A new setting gets one table row there and an explained line in
  [.env.example](.env.example) in the same pull request.
- **[docs/](docs)** — the guide for AI agents, and moving from old versions.
- **This file** — how to contribute and build.
