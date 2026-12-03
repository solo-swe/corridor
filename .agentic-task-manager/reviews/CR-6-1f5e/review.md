+++
id = "01a239c1-998b-74ca-b950-8cc50dba1f5e"
number = 6
title = "SystemSsh and the OpenSsh route"
status = "approved"
tasks = ["COR-6"]
author = "claude:3d78b292"
reviewers = []
created = 2026-12-03T02:35:18Z
updated = 2026-12-03T05:07:10Z
+++

SystemSsh and the OpenSsh route (design §4, §4.1, §4.2). No new dependencies.

New public API:
- `Target::ssh(destination)`
- `Builder::known_hosts(path)`
- `Client::trust_host_key(&fingerprint) -> io::Result<()>`

How it works:
- `SystemSsh<R: Route>` (`src/transport/ssh.rs`) runs the system's `ssh` with corridor's fixed options, then the route's own, then the start command.
- `OpenSsh` (`ssh/open_ssh.rs`) is the first route. Its `dial` asks `ssh -G` for the user's known-hosts files and adds corridor's own file after them.
- The `Transport` trait gains `explain` (what an early end means) and `trust`. Both have defaults, so `Local` and the test fakes don't change.
- The supervisor calls `explain` when an `ssh` exits 255 before the HELLO. While `Failed(HostKeyUnknown)`, it takes `trust` and connects again.

Decisions to check:
- **Reading an unknown key uses `ssh` itself, not `ssh-keyscan` as the design said.** `ssh-keyscan` ignores `~/.ssh/config`: aliases, ports, `ProxyJump` and `HostKeyAlias`. The scan runs `ssh` with these settings:
  - `StrictHostKeyChecking=accept-new` into a scratch file beside corridor's file;
  - `PreferredAuthentications=none`, so it offers no credential, the login fails, and nothing runs;
  - `ControlPath=none`, and a 30 s limit.

  Then `ssh-keygen -l` gives the fingerprint, and the scratch file is deleted. The exact line `ssh` wrote waits in memory, and only the same fingerprint can trust it. The rule itself is unchanged: a key is pinned only on the user's word, and `~/.ssh/known_hosts` is never edited. §4.2 is updated. **This is a security-rule area, so it needs your OK.**
- **Not checked against a real sshd here** (none runs on this Mac). I checked the `-o` parsing with the real `ssh -G`: the quoted paths, `~` expansion, and every option being accepted. COR-9 has a note to confirm the scan, the options and the recorded stderr texts on the container.
- **Extra options beyond the design's line:**
  - `UpdateHostKeys=no` guarantees the user's files aren't edited.
  - `ClearAllForwardings=yes` and `ForwardAgent=no` apply §8's "no port forwarding through corridor".
- **The start command goes through `exec sh -c '…'`,** so a fish or csh login shell still runs it. The command has no single quote, and a debug assert checks that.
- **`UserKnownHostsFile`:**
  - It lists the user's files (from `ssh -G`, with OpenSSH's default as the fallback), then corridor's, each double-quoted. Without the user's files, overriding the option would drop them.
  - Limitation: a user's known-hosts path with spaces can't be read back from `-G` (it prints paths unquoted). Such a host would ask once and be pinned in corridor's file.
- **Error mapping** works only on exit 255, from the stderr tail:
  - changed, or DNS spoofing → `HostKeyChanged`;
  - `No … host key is known` → `HostKeyUnknown`;
  - `Permission denied` or `Too many authentication failures` → `AuthFailed { reason: that line }`;
  - anything else is a network error and is retried. That includes a key that couldn't be read.
- **A bad destination** (empty, starting with `-`, or with spaces or control characters) fails `connect()` with `AuthFailed`, because the closed set has no better fit. Tell me if you'd prefer another variant.
- **The default known-hosts file:** `<config>/<NAME>/corridor/known_hosts`, mode 0600, append-only:
  - Linux: `$XDG_CONFIG_HOME` or `~/.config`;
  - macOS: `~/Library/Application Support`;
  - Windows: `%APPDATA%`.
- **`trust_host_key` returns `io::Result`.** It gives `InvalidInput` when no key with that fingerprint is waiting: the client isn't failed on one, it's another key, or the key was already trusted.

Tests: 179 unit tests (20 new) and 3 doctests.
- **Pure:**
  - the full `ssh` command line;
  - only exit 255 being explained;
  - error mapping from recorded OpenSSH stderr, including network errors left to retry;
  - parsing `ssh -G`, and its fallback;
  - quoting, and a path with `"` refused;
  - the scan's arguments and the fingerprint parsing;
  - destination checks;
  - the default file location.
- **Trust, on files:** written only for the confirmed fingerprint, mode 0600, added to rather than replaced, trusted only once, and nothing written when no key is waiting.
- **End to end with a fake `ssh` and `ssh-keygen` and the real host program:**
  - an unknown host fails with its fingerprint, writes nothing, and leaves no scratch file. A wrong fingerprint is refused; the right one writes the line and connects, and calls work;
  - a known host connects at once with the exact options;
  - a refused login gives `AuthFailed` with ssh's line;
  - a changed key is a hard stop: no retry, and it can't be trusted;
  - a host that's down is retried until it's up;
  - an option-like destination is refused.

Checked on macOS: clippy `-D warnings`, fmt, rustdoc `-D warnings`. The fake-`ssh` tests are Unix-only.
