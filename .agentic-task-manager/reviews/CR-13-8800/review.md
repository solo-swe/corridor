+++
id = "01a23acb-d6df-766f-945e-8c37337d8800"
number = 13
title = "Property tests of the wire with proptest"
status = "approved"
tasks = ["COR-20"]
author = "claude:3d78b292"
reviewers = []
created = 2026-12-03T07:26:07Z
updated = 2026-12-03T07:30:03Z
+++

Property tests of the wire with proptest (a dev dependency since COR-13), plus the Rust guide's rule for them.

**`src/wire/frame.rs`:**
- any valid frame of every kind decodes back to itself, and takes exactly its bytes;
- frames decode the same whatever pieces they arrive in (1 to 4 KiB, cycled);
- any length past the limit is refused from its 4 bytes alone;
- any payload size a kind refuses (Data over 32 KiB, Credit other than 4 bytes, Reset with any payload) is refused from the 9-byte header;
- any 0 to 64 bytes decode without panicking, and a frame found there encodes back to exactly those bytes.

**`src/wire/preamble.rs`:**
- the preamble is found behind any noise up to 64 KiB;
- it is refused behind 64 KiB + 1 to 1,024 bytes;
- any cut before it ends waits for more.

The noise is a short random pattern repeated out to a random length. Generating up to 64 KiB byte by byte took 5 s in a debug build.

**`src/wire/flow.rs`:**
- over any sequence of sends and reads, the window's parts add up to 1 MiB;
- the sender's credit equals the receiver's;
- every grant is at least half a window, and less than half a window read is ever held back;
- a reader that keeps up never stalls the sender;
- any DATA past the credit is refused.

**The guide:** property tests sit in a `properties` module inside the unit tests they extend, with the default case count, and regressions are kept in `proptest-regressions/`. A slow strategy is made cheaper, never the case count lowered.

**Decision to check:** the task named `src/wire/<module>/tests.rs`, but these modules keep their tests inline, so the properties sit inline too, in a nested `properties` module. None of the files reads badly yet.

Checked on macOS: clippy `-D warnings`, fmt, and `cargo test`. The unit tests take 1.8 s, up from 0.5 s.
