# Agent Guidelines

This file is for changing the code. To install or use the program for someone, read
`docs/ai-agent.md` instead (`./mangogreen setup`, `./mangogreen doctor`).

The product is **MangoGreen Downloader**, a sibling of MangoGreen Subtitle: a Rust engine with
its web page, Docker image and Firefox extension. It started as a fork of MeTube (Python and
Angular), whose code is gone. Keep these old names, because existing installations depend on them:
the state folder `.metube`, the extension ID `metube-sniffer@local`, the browser storage key
`metube.quality` and the fallbacks for `METUBE_*` in `compose.yaml`.

## Project scope — read this before planning a feature

The contract is: give it a URL, or a stream that the extension found, and a correct file appears.
Check your plan against this line before writing any code.

**In scope:** finding the video, choosing the quality, downloading, joining tracks without
re-encoding, the queue, and the web page and extension for these.

**Out of scope — managing files after they exist:**

- Tag editors, metadata dialogs, or any workflow that rewrites files after the download.
- Library organization: moving or renaming existing files, watch folders and similar.
- Lookups against external metadata services, or any other new network traffic beyond the site
  that the video is on.
- Getting around DRM.

Playlists, channels, subscriptions and subtitles are not supported. Ask the user before adding one.

**Corollaries:**

- Site-specific code belongs in `crates/extractor/src/sites/`, ported from yt-dlp, never in the engine.
- Supplemental processing must never fail a download that otherwise succeeded: warn and continue.
- Keep a feature minimal at first. A sensible default beats a new setting.

## Documentation: where content goes

- **README.md** — the user guide, in Korean and for beginners: installing with Docker, use, settings
  and troubleshooting. Settings are **one table row per variable**, a sentence or two at most.
- **.env.example** — the same variables with an explanation, all commented out. `./mangogreen setup`
  copies it to `.env`. A PR that adds a variable to `compose.yaml` adds it here and to the README.
- **rust-engine/README.md** — the engine without Docker and its environment variables.
- **docs/ai-agent.md** — for agents that install and repair; **docs/upgrade.md** — moving from old versions.
- **CONTRIBUTING.md** — the scope summary for humans, the feature request policy,
  and building and testing locally.

The README isn't published to Docker Hub, so relative links are fine.

## Tech stack

- **Engine:** Rust 2024, axum, tokio, reqwest with rustls. State is kept in JSON files.
- **Web page:** one file without a build step, `rust-engine/static/index.html`, embedded in the binary.
- **Extension:** Firefox Manifest V2, plain JavaScript without a build step.
- **Container:** multi-stage Alpine image with the engine and a minimal ffmpeg.

## Build & test commands

```bash
# Rust engine and crates (run from repo root; binaries land in target/)
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked

# Firefox extension
node --test extension-firefox/tests/*.test.cjs
```

These run in CI (`.github/workflows/rust.yml`) on every pull request. After changing
`compose.yaml` or `mangogreen`, also run `./mangogreen setup`, `./mangogreen doctor` and
`rust-engine/docker-check.sh`, which CI does not run. All of them must pass.
Tests must not use the network. `rust-engine/check-sites.sh` checks the real sites by hand.

`.github/workflows/image.yml` publishes `ghcr.io/acee90/mangogreen-downloader` (amd64 and arm64)
from every push to master that changes the engine, so a PR must be release-ready exactly as
merged. Pull requests that change how the image is made build and check it on both architectures.
`./mangogreen setup` pulls that image, and builds instead when the engine's code differs from master.

## Commit messages

A commit that resolves an issue must close it, with a GitHub closing keyword in
parentheses at the end of the subject line:

```
fix(engine): keep the queue order after a restart (closes #40)
```

Because master is the default branch, the issue
closes at the moment the fix is merged, and keeps a permanent link to the commit that
fixed it. A bare `(#40)` is only a reference — and reads as a pull-request
number — so it does not count; the keyword is what closes the issue.

Auto-closing leaves only a commit stub on the issue, which is not an answer to
whoever reported it. Post an explanatory comment as well: what the cause was, what
changed, and anything the reporter needs to do differently.

## Style

Follow `.editorconfig`: 4 spaces in Rust, 2 spaces elsewhere, UTF-8, LF line endings and a final
newline. Text that users see is Korean; code, comments and commit messages are English.

## Project structure

```
rust-engine/src/server.rs      — HTTP API, the web page, and which origins and hosts may call it
rust-engine/src/auth.rs        — the optional password
rust-engine/src/models.rs      — configuration from the environment, requests, queue and settings
rust-engine/src/net.rs         — HTTP clients and the guard for the local network
rust-engine/src/firefox.rs     — cookies from the Firefox on this computer
rust-engine/src/cli.rs         — the `get` and `list` commands
rust-engine/src/downloader/    — jobs: site, select, hls, direct, mux, retries, limits, temporary files
rust-engine/static/index.html  — the web page
crates/extractor/              — finds streams behind page URLs; see its README to add a site
extension-firefox/             — the extension
mangogreen                     — setup, doctor, get, list, stop
```

## Security invariants

User input and what websites return (titles, URLs, cookies, playlists) are untrusted. Use the
existing guards instead of hand-rolling:

- Downloads that start from a web page go through `Web::public_only` in `net.rs`, which refuses the
  local network. A stream address from the user or the extension goes through `Web::for_stream`:
  the stream itself may be local, but one on the internet must not lead into the local network
  with its playlists and redirects.
- File names go through `sanitize_filename_component` in `models.rs`, and files reach the save
  folder through `Workspace::publish`.
- Every API route stays behind the origin, host and login checks in `server.rs`.
- Cookies go only to the site they belong to, and never into logs, history or error messages.
