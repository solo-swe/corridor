+++
id = "01a23a46-528f-764f-9d36-f609bf16973d"
number = 7
title = "Installing the host program"
status = "approved"
tasks = ["COR-8"]
author = "claude:3d78b292"
reviewers = []
created = 2026-12-03T05:00:16Z
updated = 2026-12-03T05:15:47Z
+++

Installing the host program (design §6.1, §6.2).

New public API:
- `HostProgram::bundled(dir)`
- `HostProgram::existing(command)`
- `Builder::host_program(program)`

New dependency: `sha2` 0.11, without default features, as agreed in the session. `cargo deny` passes.

`release { base_url, sums }` is split off to **COR-17** (backlog), since it needs an HTTP crate to propose.

How it works (`src/client/install.rs`):
- On the start command's exit 65 before the HELLO, the supervisor installs, then connects again with no backoff. The steps:
  - `uname -sm`;
  - the build for that platform from `dir`;
  - its SHA-256 on the client;
  - the upload command, with the build on stdin into `<app>-<release>.part`, reported as `Installing { sent, total }` every 64 KiB;
  - the check command.
- While installing, it keeps taking the app's commands: requests wait, and close or go offline stop the install.

Decisions to check:
- **Build file names:** `dir/<rust target>`, e.g. `dir/x86_64-unknown-linux-musl`.
  - `uname` maps as follows:
    - Linux `x86_64`/`amd64` → x86_64 musl;
    - Linux `aarch64`/`arm64` → aarch64 musl;
    - Darwin → `<arch>-apple-darwin`, then `universal-apple-darwin`.
  - Anything else, or no file for it, is `UnsupportedPlatform { os, arch }`, from `uname` and cut to 64 characters each.
- **The check command** is one fixed string with only the name, the release and the hex sum in it:
  - it uses `sha256sum`, or `shasum -a 256`, and exits 68 when the remote has neither;
  - a sum mismatch exits 66;
  - then `chmod 700`, `--version` must print exactly the release (otherwise 67), then `mv -f`;
  - a failing `.part` is deleted.

  The upload and the check are two `ssh` runs, as the design's diagram shows, so a cut upload leaves only a `.part`, which the start command never runs.
- **Requests made before the install aren't failed.** No host program ran, so nothing the client pipelined was seen, and the calls go again on the next connection. A call made at once on a fresh remote just waits through the install. (Before this task, exit 65 failed them with `InstallFailed`.)
- **Retrying:**
  - an `ssh` failing itself (255), or a transport error, mid-install is retried after a backoff;
  - a host program still missing right after an install is `InstallFailed`, to avoid a loop;
  - the flag resets once a connection reaches the HELLO.
- **`existing(command)`:**
  - It starts `exec <command> corridor`, and `sh`'s 127 means "not there" → `InstallFailed`.
  - **I dropped the design's `--corridor-version` check:** the HELLO already checks `NAME` and `VERSION` (§6.3 said existing mode fails with `ProtocolMismatch` anyway), and the host program has no such flag.
  - The command must be letters, digits, `_ . / -`, optionally after `~/`, and not start with `-`. Otherwise `connect()` returns `InstallFailed`.
- **No `HostProgram`:** exit 65 is `InstallFailed`, with a reason saying the client has no builds to install. That keeps COR-5's behavior.
- **Output limit:** a command's stdout and stderr are read up to 64 KiB each, and only the first 500 characters of stderr go into the reason.

Tests: 194 unit tests (15 new) and 3 doctests.
- **Pure:**
  - the uname-to-target table;
  - the hex sum (the standard `abc` vector);
  - the exact upload command and the check command's parts;
  - which `existing` commands pass.
- **Install over `Local` with a temporary home and the real `sh`, `sha256sum` or `shasum`:**
  - missing, then installed: the file is 0700, its folder is 0700, no `.part` is left, and the final state is `Installing { total, total }`;
  - a build reporting another release, and one that isn't executable, both fail "didn't run" and leave nothing;
  - no build for the platform gives `UnsupportedPlatform`, before anything is uploaded;
  - a wrong sum gives exit 66, and the `.part` is removed;
  - a cut upload leaves only `notes-1.4.0.part`, the start command still exits 65, and the next install replaces it;
  - an absolute `XDG_DATA_HOME` is followed.
- **The client end to end over `Local`:**
  - an empty home, a call made at once, then installed from the builds and answered;
  - no build gives `Failed(UnsupportedPlatform)`;
  - `existing` started from outside the install folder with nothing installed, missing gives `InstallFailed` with the reason, and a shell-ish command is refused at `connect()`.

Not covered: a name or version outside the pattern can't reach these commands, since `AppName` and `Version` are checked types; the existing tests for `connect()` refusing them still pass.

Checked on macOS: clippy `-D warnings`, fmt, rustdoc `-D warnings`, and `cargo deny`. The install tests are Unix-only.
