+++
id = "01a23787-c402-7375-8214-bfbe290b82fa"
number = 2
title = "The wire and the Local transport"
status = "approved"
tasks = ["COR-3"]
author = "claude:3d78b292"
reviewers = []
created = 2026-12-02T16:12:54Z
updated = 2026-12-02T16:45:02Z
+++

The wire (design §5) and the `Local` transport (§4), as plain functions over buffers plus a thin async reader and writer. Everything is `pub(crate)`: the public API (§3) comes with the host and client halves. Until those use it, each module expects `dead_code` outside tests, with the reason given.

New dependencies, as agreed: tokio (io-util, process, sync; dev: macros, rt, test-util), serde, serde_json, thiserror, and tracing without default features (its `attributes` feature pulled in a second `syn`).

Decisions to check (each is now in design §5 or §4):
- **Kind bytes are 1–7**, in the table's order. Only HELLO goes on stream 0.
- **Limits per kind.** HELLO, OPEN and END share MSG's 4 MiB limit, since each carries one value. CREDIT is exactly 4 bytes and RESET is empty. An oversized length fails from the 4-byte header alone, before any payload is buffered.
- **Flow control counts DATA only.** Counting MSG couldn't work: a 4 MiB MSG is bigger than the 1 MiB window. The receiver gives credit back after half the window is read. A grant that would take the window past 1 MiB is a peer error.
- **The HELLO's `host` gets a `hostname`.** §7.1's `Connected` lists a host name, which §5 left out.
- **Unknown JSON fields are ignored**, so a later version can add fields.
- **`Local` runs `sh -c <command>`** with HOME set and only PATH kept, like sshd on a Unix remote. Its tests are therefore `cfg(unix)`, so Windows CI builds `Local` but doesn't run its tests.
- `FrameWriter::close(self)` drops the stream. tokio's `ChildStdin` only closes when it's dropped, and the host exits when its stdin ends.
- `AppName` and `Version` are newtypes checked against `^[a-z0-9][a-z0-9.-]{0,63}$`. Their errors don't echo the input.

Tests: 66 unit tests, covering golden vectors for every frame kind and for the HELLO, OPEN and END JSON; each limit at and one past (MSG, DATA, CREDIT size, 64 streams, the credit window, 64 KiB of noise); a partial frame cut at every byte; a sender over its credit; interactive before bulk under load; the preamble behind a motd, at 64 KiB and past it, and an output that ends early showing what came; frames through `sh -c 'echo motd; exec cat'`.

Checked locally on macOS: clippy `-D warnings`, fmt, rustdoc `-D warnings` and cargo deny all pass. Not pushed.
