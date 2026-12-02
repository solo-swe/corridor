+++
id = "01a235ce-1c85-744b-a803-8b4c6cf02833"
number = 1
title = "CI on Linux, macOS and Windows"
status = "approved"
tasks = ["COR-2"]
author = "claude:3d78b292"
reviewers = []
created = 2026-12-02T08:10:29Z
updated = 2026-12-02T15:48:47Z
+++

CI for the three platforms, per AGENTS.md's CI section.

What to check:
- `.github/workflows/ci.yml`: a matrix job per runner (`ubuntu-24.04`, `macos-15`, `windows-2025`) that runs build, test, clippy `-D warnings`, `fmt --check` and `doc` (with `RUSTDOCFLAGS=-D warnings`), all with `--locked`. A separate Linux job runs `cargo deny check`.
- The pins: `actions/checkout` at v7.0.1 by SHA, with `persist-credentials: false`. The token is `contents: read` and runners are pinned by version. The toolchain comes from `rust-toolchain.toml` through `rustup toolchain install`, so no toolchain action is used.
- **cargo-deny is installed with `cargo install cargo-deny --version 0.22.2 --locked`, not EmbarkStudios/cargo-deny-action.** That action is a Docker action whose Dockerfile base image isn't pinned by digest, which AGENTS.md's rule rules out. The cost is a few minutes of compiling per run, with no cache yet.
- `.github/dependabot.yml`: weekly updates for github-actions.

Checked locally (macOS): build, test, clippy, fmt, rustdoc `-D warnings`, and `cargo deny check` (with local cargo-deny 0.20.2) all pass. The workflow itself hasn't run yet. "Done when: CI green on main" needs the push, which is the maintainer's.
