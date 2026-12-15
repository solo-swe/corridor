# corridor — development

corridor is a Rust library for an app to reach its remote side over SSH: one connection per machine carrying many
streams, a host program it installs and versions on the remote, the system's `ssh` or its own SSH client (a Tailscale
SSH host reached like any other), and reconnecting.
[docs/design.md](docs/design.md) is what it is and why; read it before changing the API or the wire.

Written in American English: code, docs, messages and comments (color, behavior, license, canceled).

## Layout

- `src/` — the library crate `corridor` (the [Rust guide](docs/guides/rust.md) has its rules)
- `bridge/` — the `corridor-bridge` program, the bridge corridor installs on remotes; `bridges/` — the companion crate
  `corridor-bridges` of its embedded builds: the release's, which release CI puts in `bridges/builds/` (their sums go
  in `src/client/install/SHA256SUMS`), and one for this machine, which its build script builds with a nested
  `cargo build` (so a change under `src/` or `bridge/src/` rebuilds the bridge too)
- `tests/` — integration tests, one file per area
- `docs/design.md` — the design: the API, the routes, the wire, the host program, the states, security, tests
- `docs/acceptance.md` — the acceptance tests run by hand on real computers and phones
- `docs/guides/rust.md` — the coding guide
- `.agentic-task-manager/` — this repository's task list ([atm](https://github.com/solo-swe/agentic-task-manager));
  tasks are `COR-<n>`
- `deny.toml` — cargo-deny's rules; `rust-toolchain.toml` — the pinned toolchain

## Commands

From the repository root:

- `cargo build`, `cargo test`
- `cargo clippy --all-targets -- -D warnings`
- `cargo fmt --all` (and `--check` in CI)
- `cargo deny check`
- `cargo doc --no-deps` (the public API's docs; warnings are errors, from `.cargo/config.toml`, as in CI)
- `cargo make acceptance`: the real-SSH tests and the acceptance scenarios that run in containers, in Docker Compose,
  with a Markdown report in `target/acceptance/` ([tests/compose](tests/compose/README.md)); after large changes and
  before a release, not in CI

## Rules

- **corridor knows no app.** It never names or assumes a particular app; examples use an imaginary one. What an app
  does with corridor is that app's own design.
- **Ideas from herdr mobile's docs, never its code.** herdr mobile (GPL-3.0) is the model the design credits; corridor
  is Apache-2.0 and is written fresh.
- **The design moves with the code.** A change to the public API, the wire, the install commands or a security rule
  updates `docs/design.md` in the same commit.
- **The wire is versioned.** A change to a frame's encoding changes the preamble's version and its golden vectors.
- **Dependencies are proposed first** (the Rust guide), and `cargo deny check` passes.

## Security

The design's §8 is the threat model and the rules, each with the test that checks it; the README's security section
(from 0.1.0) lists them for users. A change that touches a rule (the commands sent to the remote, host keys, the
install, the limits, what the host program may do) keeps the rule and its test, or changes both with the maintainer's
agreement.

## Testing

- **Every case, not a coverage number:** each behavior's happy path, failures and refusals, input classes and limits,
  and connection states.
- **Unit tests isolate their unit** with hand-written fakes behind traits; layers together are integration tests in
  `tests/`.
- **No network in `cargo test`**: the `Local` transport and in-memory pipes. Real SSH runs only in CI's Linux
  container job; a Tailscale SSH approval is tested against a fake `ssh` and a container `sshd` with a banner, and by
  hand on a real tailnet before a release that changes it.

## CI

Linux, macOS and Windows: build, test, clippy, fmt, doc, `cargo deny`. Pinned: actions by commit SHA, container images
by digest, runner images by version, the token read-only (`permissions: contents: read`), checkouts without stored
credentials.

## Workflow and releases

- **Commits go straight to `main`** (atm's workflow `direct`). Never force-push.
- **Releases** are tagged `v<version>` on `main` and published to crates.io by CI, through trusted publishing: no
  crates.io token is stored anywhere, and no agent or person runs `cargo publish`. Each release has a `CHANGELOG.md`
  entry. In order:
  1. With `Cargo.toml` (and `bridges/Cargo.toml`) at the version on `main`, start the `Release` workflow with it
     (`gh workflow run release.yml -f version=<version>`). It builds the bridge for the four remote platforms, writes
     their `SHA256SUMS`, and makes a draft release `v<version>` with them.
  2. Commit that `SHA256SUMS` as `src/client/install/SHA256SUMS`, and push it.
  3. Tag `v<version>` on that commit and push the tag. The `Publish` workflow (in the `release` environment, which
     may ask the maintainer's approval) checks the tag, puts the draft's Linux builds in `bridges/builds/` after
     checking them against the committed sums, publishes `corridor-bridges`, then `corridor`, and publishes the draft
     release.
  4. The commit that starts the next version (its first version bump) empties `src/client/install/SHA256SUMS` back to
     its comment lines: the sums are the released version's, and its download address names that version.
  5. A new crate of the workspace is published once by hand by the maintainer, so that crates.io can trust this
     repository's `publish.yml` for it (crates.io: the crate's Settings, Trusted Publishing).
- **Tasks and reviews** go through atm: `atm vcs commit COR-<n> --file …` for a task's files, and a code review of
  each task's change (`atm review create`).
