+++
id = "01a23a5d-5881-7606-9ee9-336c580f9c22"
number = 9
title = "Rename the host program to the bridge, and a glossary"
status = "approved"
tasks = ["COR-18"]
author = "claude:3d78b292"
reviewers = []
created = 2026-12-03T05:25:25Z
updated = 2026-12-03T05:28:12Z
+++

The rename agreed in CR-7 (c1–c4): what corridor installs on the remote is the **bridge**, between the client and the app's own remote side, which corridor never touches.

**Public API:**
- `HostProgram` → `Bridge` (`Bridge::bundled`, `Bridge::existing`)
- `Builder::host_program` → `Builder::bridge`
- `corridor::host` → `corridor::bridge` (`bridge::run`, `bridge::Handle`; `Ctx`, `EventSink` and `ByteSink` move with it)
- `src/host*` → `src/bridge*` (`git mv`, so history follows)

**No change to the wire or behavior:** the start command's `corridor` argument, the install folder and file names, and the exit codes are the same. Only the wording of some error reasons changes ("the host sent …" → "the bridge sent …").

**The design:**
- A new **§1.1 Glossary**, put there so no section is renumbered:
  - the three parts in a table: the client, the bridge, and the app's remote side (where each runs, who writes it, who installs it);
  - the terms: remote and host, protocol, release, version and wire version, target, route, transport, connection, stream and its kinds, frame, preamble, HELLO, credit, handler, install folder, start command, known-hosts file, and states.
- "Host program" → "bridge" throughout, plus the places where "host" meant the bridge process: §3.1's and §3.3's titles, §3.4, the preamble, the stream rules, the client's side of §5, §7.1 and §7.2, and §10.

**Kept as "host":**
- what is about the machine: host keys, known hosts, the HELLO's `host` field and `HostInfo` (the remote's OS, CPU, user and home);
- the glossary says so.

**Also updated:**
- code comments, error reasons and test names (`close_ends_the_bridge`, `a_missing_bridge`, `a_bridge_killed_mid_call_and_mid_subscription`);
- the README, the Rust guide and Cargo.toml's description;
- the open tasks: COR-11, COR-15, COR-16, and COR-17, which is now named `Bridge::release`.

**Decision to check:** the task's description listed "ticket" among the glossary's terms. corridor has no such concept, so it was left out.

Checked on macOS: clippy `-D warnings`, fmt, the whole `cargo test` (194 unit tests, 24 scenarios, the doctests), `cargo doc` and `cargo deny`.
