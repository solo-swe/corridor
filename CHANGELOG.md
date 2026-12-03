# Changelog

## 0.1.0

The first release of the library.

- **The protocol:** an app names its messages (calls, subscriptions, bytes streams), its version and its endpoint in
  one `Protocol` type, which its client and its remote side share.
- **The client:** `Client::<P>::connect(target)` over the system's `ssh`, with the user's own config, keys and agent
  (`Target::ssh`), or on this machine (`Target::local`). Calls, subscriptions and bytes streams share one connection
  per machine, with flow control and 64 streams at a time. The connection's state is watchable (connecting,
  installing, connected, reconnecting, offline, failed); a lost link reconnects with backoff, and subscriptions are
  opened again (`Update::Resubscribed`).
- **Host keys** are pinned on first use, in corridor's own known-hosts file, after the user's own; an unknown key waits
  for the user to confirm its fingerprint (`trust_host_key`), and a changed key is a hard stop.
- **The bridge:** corridor's own program on the remote, which it installs, keeps at its version (the 3 most recently
  used kept) and starts over the SSH channel. Its builds come embedded in the client (Linux x86-64 and arm64, the
  companion crate `corridor-bridges`), downloaded by the remote, or downloaded by the client and uploaded (macOS
  arm64 and x86-64 too), each checked against the SHA-256 sums compiled into the client.
- **Endpoints:** a Unix socket or a loopback TCP port, served with `corridor::remote::serve`; a command the bridge runs
  once per stream; a shared library the bridge loads, exported with `corridor::remote::export!` (C ABI version 1,
  `docs/corridor.h`).
- **Examples:** `chat` (one per endpoint kind: `chat`, `chat-tcp`, `chat-cli`, `chat-lib`) and `fetch`.
- **Security:** the README's security section lists the rules and the tests that check them.

Not yet: Android and iOS clients (they have no `ssh` command), the Tailscale route, Windows remotes.

## 0.0.0

- A placeholder that holds the name `corridor` on crates.io. The library is designed in `docs/design.md` and arrives
  in 0.1.0.
