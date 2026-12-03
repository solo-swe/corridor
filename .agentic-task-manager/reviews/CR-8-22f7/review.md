+++
id = "01a23a4a-4b07-71ce-b73c-93187c4622f7"
number = 8
title = "Client-host scenario suite"
status = "approved"
tasks = ["COR-12"]
author = "claude:3d78b292"
reviewers = []
created = 2026-12-03T05:04:37Z
updated = 2026-12-03T05:20:20Z
+++

The client-host scenario suite (agreed in CR-2): `tests/scenarios.rs` and `tests/scenarios/`. It uses only the public API, and each scenario is written once and run over every available transport.

How it is built:
- **`harness = false`** (a `[[test]]` entry in Cargo.toml). `host::run` reads the process's own arguments, so a libtest binary can't serve as `<program> corridor`. Instead the binary is both halves:
  - with `corridor` as its argument, it's the host program, serving the suite's protocol;
  - otherwise a small runner runs the scenarios one at a time, each in a thread and a current-thread runtime of its own, with a 60 s limit.

  `cargo test --test scenarios <filter>` runs the scenarios whose names contain the filter. The output is libtest-like, and any failure exits 1.
- **The fixture** (`fixture.rs`): `Fixture::new(transport, remote)`. `Transport::available()` is `[Local]` for now, and the SSH test job (COR-9) adds `SystemSsh` against its container, with no change to the scenarios. `Remote` is one of:
  - `Installed`;
  - `Missing`;
  - `Noisy(bytes)`, a banner before the preamble;
  - `InstalledAs(name)`.

  The host program is a script in a temporary home that execs this binary.
- **Hurting the link** goes through the protocol: `Exit` kills the host program, `Hang` and `Sleep` delay it, and `go_offline` cuts it. `Pid` and `Written` let scenarios check the host side.
- **Windows:** the scenarios are `cfg(unix)`, because `Local` needs `sh`. On Windows the binary prints that and passes.

The scenarios (24, listed at the top of `tests/scenarios.rs`):
- **Happy paths:**
  - a call, with `HostInfo`;
  - 200 calls at once;
  - a subscription to its end;
  - 3 windows + 12 KiB of bytes, compared byte for byte;
  - a first call made while `Connecting`;
  - `close` ending the host process, checked with `kill -0`.
- **Failures:**
  - a handler error, retryable;
  - the host killed mid-call (both calls `LinkLost`) and mid-subscription (`Resubscribed`, then the event again);
  - `VERSION` 2, and another app's `NAME`, as `ProtocolMismatch`;
  - no host program (`InstallFailed`);
  - a 60 KiB banner works, and 70 KiB is `ProtocolMismatch`;
  - a call dropped after 200 ms, with the next call on the same host process.
- **Limits:**
  - a request of exactly 4 MiB echoes back, and one byte more is `TooLarge` (the envelope is measured, not guessed);
  - a reply of exactly 4 MiB, and one byte more is `TooLarge`, with the connection kept;
  - 64 hanging calls: the 65th waits, and aborting one lets it through;
  - with nothing read for 500 ms, the host has written at most one window of an 8 MiB stream;
  - a call answered in under 2 s during a 32 MiB download.
- **States:**
  - Connecting, then Connected;
  - a lost link gives `Reconnecting { attempt: 1 }`, with its wait 0.4–1.1 s from the loss, then Connected;
  - offline, a call failing `LinkLost`, then `retry`, and a call right after it waiting for the connection;
  - `Failed` from a missing host, then installed and `retry` connects;
  - after `close`, Offline for good: `Canceled`, and `retry` does nothing.

Decisions to check:
- **The backoff on a paused clock isn't here:** a real host program runs on the real clock. It stays in the client's unit tests, which step through attempts 1 to 7. The suite checks the first real backoff's bounds only.
- **Scenarios run one at a time** rather than in parallel, to keep the load low on a busy machine. They take about 5 s.
- **The design's §10** names the suite.

Checked on macOS, run twice: clippy `-D warnings`, fmt, and the whole `cargo test`.
