+++
id = "01a2388b-1d62-748c-9970-d4bf3fbd867a"
number = 4
title = "The client half and reconnecting"
status = "approved"
tasks = ["COR-5"]
author = "claude:3d78b292"
reviewers = []
created = 2026-12-02T20:56:10Z
updated = 2026-12-03T01:16:47Z
+++

The client half and reconnecting (design §3.2, §7). New public API: `Client`, `Builder`, `Target`, `State`, `HostInfo`, `Error`, `Subscription`, `Update` and `ByteStream`.

No new dependencies. tokio gains the `macros` (for `select!`) and `time` features in the library.

How it works: one supervisor task per client (`src/client/supervisor.rs`). It owns every stream the app wants, keyed by a ticket that lives as long as the client. Between connections it waits out the backoff, or stays offline or failed. While connected (`supervisor/link.rs`) one loop handles the app's commands, the host's frames (from a reader task), and the ping deadline. A writer task sends the client's frames, which are all interactive, so it has no outbox.

Decisions to check (each is in the design now, or noted on a later task):
- **The keep-alive `PING` is a fourth OPEN kind, `ping`.** The host ends it at once with `END {}` and runs no handler. The wire had no PING frame, and a "call" can't be one, since calls are the app's typed `Call`. A ping goes out after 30 s with nothing from the host. With nothing for 30 s more, the link is lost. A host without `ping` would still answer, with END `bad_request`. Wire §5 and §7.2 are updated, and there is a new golden JSON for the ping OPEN.
- **`connect()`, `subscribe()` and `bytes()` are synchronous** (`.connect()?`, not `.connect().await?`). They only queue work, and as async fns clippy flags them as `unused_async`. `call` and `close` stay async. The design sketch is updated.
- **`Subscription::next()` instead of `impl Stream`.** `Stream` needs `futures-core`, a new dependency, so I've left it as a proposal.
- **Request timing:** requests made while connecting or reconnecting wait (the first ones go right behind the HELLO). While `Offline` or `Failed`, calls and bytes fail at once; subscriptions wait. More than 64 streams queue on the client until a slot frees.
- **`Target::local(home)` is public.** It's the only target until COR-6 (`ssh`) and COR-7 (`tailscale`), and the design already calls Local "for the developer's own machine". `HostProgram` and `.host_program()` move to COR-8, since they do nothing without installing. Notes are on COR-6, COR-7 and COR-8.
- **Exit 65 before the HELLO is `Failed(InstallFailed)` for now.** COR-8 turns it into `Installing`. Other early ends are retried, and more than 64 KiB of noise is `ProtocolMismatch`.
- **The fixed start command** (design §4) now does what §6.2 and the host's pruning say. It follows `$XDG_DATA_HOME` only when absolute, and exits 65 itself when the program isn't executable. The design's old `exec … || exit $?` gave 127, not 65.
- **Errors:**
  - `ProtocolMismatch { reason }` also covers a request that doesn't serialize and a reply or event that doesn't decode, because the closed set has no better fit. Tell me if you'd rather have a variant of its own.
  - `AuthFailed` gained `{ reason }`, as §4.4 says.
  - `Remote` holds a `RemoteError`.
  - The host's `too_large` END becomes `TooLarge`, and a host RESET becomes `Remote` with code `reset`.
- **The app's controls:** `retry()` (from Offline or Failed, or now rather than after the backoff) and `go_offline()`. `Client` is `Clone`, and the connection ends when the last handle is dropped. Streams hold only a weak handle.
- **Backoff:** a random wait in the upper half of each step (1, 2, 4, … 60 s), from std's `RandomState` with no `rand`. The count starts over once a connection reaches the HELLO.
- **Cleanup:** the module-wide `dead_code` expectations on `wire` and `names` are gone. Three test-only accessors are now `#[cfg(test)]`. `Version::as_str` will return when COR-8 needs it.

Tests: 159 unit tests (49 new for the client) and 3 doctests.
- **Fake transport, on tokio's paused clock:** the test plays the host frame by frame. Covered:
  - the HELLO each way, and a pipelined first call;
  - handler errors, retryable or not, and too-large requests and answers;
  - replies that don't decode, and a call ended without a reply;
  - a subscription to its end, and ended with an error;
  - a bytes stream over 3 windows, checking every CREDIT is 512 KiB, and a host past its credit;
  - dropping a call, a subscription or a bytes stream, and the 65th stream waiting for a slot;
  - stale frames ignored, and a host breaking a stream's rules;
  - a host opening a stream or saying HELLO twice;
  - five kinds of mismatched HELLO, with no retry until `retry()`;
  - a missing host program (65), the preamble behind 64 KiB of noise and past it, and an early crash retried;
  - a lost link: the call fails, and the subscription reopens with `Resubscribed`;
  - backoff steps 1 to 7 within their bounds and starting over;
  - `retry()` skipping the backoff, a call made while reconnecting;
  - the ping at 30 s and giving up at 90 s;
  - going offline, `close`, dropping every handle, and a bad `RELEASE`.
- **Over `Local` with the real host program** (this test binary, run through an installed script):
  - calls, a handler error, a subscription, a 3 MiB bytes stream, and `close` letting the host exit;
  - a host killed mid-call: both calls get `LinkLost`, the subscription comes back with `Resubscribed` and its event, and new calls work;
  - a host of another `VERSION` gives the exact `ProtocolMismatch`;
  - a missing host program.
- **The start command over `Local`:** missing, not executable, found in the home, and an absolute or relative `XDG_DATA_HOME`.
- **Runnable doctests for `Client` and `host::run`** (`standalone_crate`, `ignore-windows`): the example is both programs, client and host. It installs itself as a symlink and talks to itself over `Target::local`.
- **The host side:** a test that a `ping` is answered even with every other slot taken.

Checked locally on macOS, twice for flakiness: clippy `-D warnings`, fmt, rustdoc `-D warnings`, cargo deny. Windows is unchecked here. The Local tests, the `testing` module and the doctests are Unix-only, and the fake-transport tests run everywhere.
