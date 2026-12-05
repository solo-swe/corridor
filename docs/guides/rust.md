# Rust guide

corridor's own Rust rules. General Rust idioms apply on top of these; [AGENTS.md](../../AGENTS.md) has the development
notes for the whole repository, and [the design](../design.md) what the library is.

Written in American English, names, messages and comments alike: `canceled`, `behavior`, `license`.

## Toolchain and lints

- **Pinned toolchain** in `rust-toolchain.toml`. Upgrades happen in their own commit.
- **Edition 2024.**
- **Lints** in `Cargo.toml`'s `[lints]`:
  - `unsafe_code` is forbidden. Anything that seems to need it (a file descriptor dance on the host side, say) is
    proposed first, with the safe alternatives;
  - `clippy::all` and `clippy::pedantic` are on, with any noisy pedantic lint allowed there, never in code;
  - warnings fail CI (`cargo clippy --all-targets -- -D warnings`).
- `#[allow(...)]` in code needs a short reason next to it.

## The crate and its modules

- **One library crate**, `corridor`, until a split earns its keep (a second crate only for something an app may
  want without the rest, such as the wire alone).
- **The public API is the design's §3:** `Protocol`, `Client`, `Target`, `Bridge`, `bridge::run`, `bridge::Handle`,
  `Ctx`, `EventSink`, `ByteSink`, `RemoteError`, the connection states and the error set. Anything else is
  `pub(crate)`. A change to the public API updates the design in the same commit.
- **Module files:** `foo.rs` next to a `foo/` directory, never `foo/mod.rs`.
- **One concept per module:** each public type and each concern in a file of its own.
- **Names:** structs, enums, fields and enum variants are nouns that say what the thing is (`CommandResult`,
  `ClientLog`, `SilenceableStream`), never an adjective, a participle or a clause (`Seen`, `Ran`, `Quiet`, `Shared`):
  a reader should know from the name alone whether it is a message, a record, a stream or a result. Traits may name a
  capability or a role (`Read`, `Handler`). Functions are verbs; booleans read as a statement (`is_open`,
  `has_credit`, `holds_login`).
- **Newtypes** for identifiers on the wire (`StreamId`) and for validated strings (`AppName`, `Version`, `MachineName`),
  built only through their checks, never bare `String` or `u32` in APIs.
- **No knowledge of any app.** Nothing in corridor names or assumes a particular app; examples use an imaginary one.

## Dependencies

- **Ask first.** A new dependency is proposed to the maintainer with the reason and the alternatives before it is
  added. Fewer is better: corridor is a dependency of other apps, so everything it pulls in, they pull in.
- `cargo deny check` must pass: licenses, advisories, bans, sources (`deny.toml`).
- **`Cargo.toml`** declares `rust-version`, the pinned toolchain's, and an `include` list for what is published: the
  sources, the README and the license, never the tests or the benchmarks.

## Errors

- **Typed errors** with `thiserror`: the closed set of the design's §3.2 for the client, `RemoteError` for handlers,
  each variant one a caller can act on. No `anyhow` in the library.
- **No `unwrap`** outside tests. **`expect`** only for a proven invariant, with a message saying why it can't fail.
- **Errors carry no secrets:** no key material, no environment, no payload, no more of a remote's output than the
  design allows (the first 200 bytes before a missing preamble), so an app can log them as they are.

## Async

- **tokio.** The client and the host side are async; the wire's encoding and decoding are plain functions over
  buffers, testable without a runtime.
- **Cancellation is safe:** dropping a call's future ends its stream (`RESET`), never the connection.

## Logging

- `tracing` events and spans, never a subscriber (that's the app's).
- Never log a payload; log stream IDs, kinds, sizes and timings.

## Command lines

- **Every CLI, the examples included, parses its arguments with clap's derive API** (`#[derive(clap::Parser)]`),
  with a doc comment on each command, argument and option for its help. For the examples clap is a dev-dependency,
  with only the features help and errors need.
- **The exception is `corridor-bridge`:** its two fixed forms (`corridor` and `--version`) are parsed in the library,
  which every app depends on, so it takes no CLI dependency and stays small.

## Documentation

- Every public item gets a `///` doc comment: what it does, and its arguments where not obvious.
- Public functions that can fail have an `# Errors` section; the key APIs (`Client`, `bridge::run`) have a runnable
  `# Examples` doctest, over the `Local` transport.
- `lib.rs` starts with a `//!` summary pointing to the design.
- No other comments unless the code can't say it: a non-obvious reason, an invariant or a link to the design.

## Tests

- **Every case, not a coverage number:** happy paths, each failure and refusal, each class of input (empty, one, many;
  malformed, too large; at and past each limit), each state of a connection and where they meet. A coverage floor is
  a guardrail, never the goal.
- **A unit test tests its unit alone**, with hand-written fakes behind traits (a fake `Transport`, a fake handler),
  never a mocking library.
- **Unit tests stay with the code they test**, in a `#[cfg(test)] mod tests` at the bottom of its file, until they
  hurt its reading; then `foo/tests.rs`, declared with `#[cfg(test)] mod tests;`; and when that grows large,
  `foo/tests/` with one file per group of behaviors. About 400 lines is a guideline for when a file reads badly, not
  a threshold; tables of cases may be longer, in files of their own.
- **Integration tests** in `tests/`, one file per area (`tests/wire.rs`, `tests/install.rs`, `tests/ssh.rs`).
- **Golden vectors** fix the wire's encoding; changing one is a wire version change.
- **Property tests** with proptest where the code is algebraic: the wire's encoding and decoding, the preamble's
  search, flow control. They sit in a `properties` module inside the unit tests they extend, run proptest's default
  number of cases, and keep the regressions proptest finds in `proptest-regressions/`, committed. A strategy that is
  slow to generate (megabytes byte by byte) is made cheaper, never the case count lowered.
- **No real network in the default test run.** Real SSH runs in CI's container job only (the design's §10).
- **Time is controlled:** backoff and keep-alive tests use tokio's paused clock, never real sleeps.
- **Benchmarks** use criterion, as a dev dependency with its default features trimmed, in `benches/`; they measure
  the KPIs of [ADR 0001](../adr/0001-kpis.md). A number criterion doesn't report (a p99) is sampled in a loop of its
  own in the same benchmark.
- Test names say the behavior: `sender_over_its_credit_is_reset`, not `test_credit`.
