+++
id = "01a237b7-9e88-7739-a025-f8701c86b517"
number = 3
title = "The host half"
status = "approved"
tasks = ["COR-4"]
author = "claude:3d78b292"
reviewers = []
created = 2026-12-02T17:05:10Z
updated = 2026-12-02T20:38:16Z
+++

The host half (design §3.3, §3.4, §6.3, §6.4). It is the crate's first public API: `Protocol`, `RemoteError`, and `host::{run, Handle, Ctx, EventSink, ByteSink, SendError}`.

New dependencies, as agreed: `rustix` (Unix only; `stdio` and `system`) for a safe `dup2` onto fd 1 and for `uname()`. tokio gains `rt`, `io-std` and `fs` in the library. `pin-project-lite` moved from 0.2.18 to 0.2.19 because 0.2.18 was yanked and cargo deny failed on it.

Decisions to check (each is in the design now):
- **`Protocol::RELEASE`** (new const): the app's release. The host program's file is `<NAME>-<RELEASE>`, `--version` prints it, and the HELLO's `host.version` carries it. The design's sketch had nowhere to get it from. Both `NAME` and `RELEASE` are checked against the name pattern, and a failure exits 70.
- **`Handle`:** an RPITIT trait implemented with `async fn`s, futures `Send`. `subscribe` and `bytes` have default bodies that answer `unsupported`. Each stream runs in its own task on a current-thread runtime. A client `RESET`, or an `END` on a subscription, aborts the task, which drops the handler's future; the `END` is answered with `END {}`.
- **`RemoteError` codes corridor owns:** `bad_request`, `bad_reply`, `too_large`, `unsupported`.
- **Stream rules (§5):** an even, non-increasing or 65th OPEN gets a RESET. An undecodable OPEN or body gets END `bad_request`. Client MSG or DATA on a running stream, or CREDIT on a non-bytes stream, gets a RESET. Frames for streams that aren't open are ignored. A second HELLO, a malformed frame, or a mismatched wire/NAME/VERSION exits 70.
- **The writer task** reuses COR-3's `Outbox` (interactive before bulk) behind a bounded channel of 64, holding at most 256 frames and flushing up to 32 at a time. `EventSink::send` waits when the queue is full; `ByteSink::write` waits for credit.
- **stdout:** a `dup` kept for the wire, and fd 1 pointed at `/dev/null` via `rustix::stdio::dup2_stdout`. On non-Unix (Windows remotes aren't supported) the wire is plain stdout.
- **Pruning** happens only when the program runs from its install folder (`$XDG_DATA_HOME`, absolute only, else `~/.local/share` + `/<app>/corridor/`). It sets its own file's modified time and keeps the 3 most recently modified `<app>-<valid version>` files; `.part` files, folders, links and other names are left alone.
- **`host::run`'s doctest is `no_run`.** A runnable one over `Local` needs the client, so it comes with COR-5.

Tests: 114 unit tests plus 2 doctests. For the host:
- Over in-memory pipes: every stream kind, handler errors, bad requests, too-large answers, unsupported kinds, concurrency, client RESET and END, the 64-stream limit and freed slots, stream-ID refusals, client frames that reset a stream, ignored stale frames, input ending mid-stream, and each connection-level failure.
- A bytes stream that stops at exactly 1 MiB until a CREDIT arrives (paused clock).
- Over `Local`, Unix only: the test binary starts itself as the host program. libtest's own output stands in for a motd, and a handler's `println!` and raw stdout writes don't reach the wire. Also exit 0, 64 and 70 with the reason on stderr, and `--version`.
- Pruning with 0, 3 and 5 versions, other names, a link, and outside the install folder.

Checked locally on macOS: clippy `-D warnings`, fmt, rustdoc `-D warnings`, cargo deny. Windows hasn't been checked locally (CI will check it): the host compiles there without rustix, and the process tests are `cfg(unix)`.
