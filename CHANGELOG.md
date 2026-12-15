# Changelog

## 1.0.0

The API, the wire and the install are stable: from here, anything that breaks an app's build or behavior waits for a
major version. Every public enum is exhaustive on purpose (`State`, `Error`, `LinkLoss` and the rest), so an app's
`match` covers every case and the compiler names what a new major version adds; a minor version only adds (a function,
a field of `HostInfo`). corridor's public dependencies are `tokio`, `serde` and `zeroize`, each at 1.x.

- **`State::Reconnecting`'s `why` is a `LinkLoss`** (breaking), no longer a `String`: which side to look at, typed.
  `Network(words)`, `BridgeSilent`, `BridgeEnded { code, why }`, `BridgeMisbehaved(words)`, `RemoteSideClosed`,
  `EndpointUnavailable(words)` and `NoAnswer(words)`. Its `Display` gives the words as before, so `format!("{why}")`
  keeps working.
- **`Error::InvalidTarget { reason }`** (breaking: a new variant): `Client::connect` refusing the target, an SSH
  destination (or a direct target's host or user) that could be an option, or no home folder for corridor's
  known-hosts file. These were `AuthFailed`, which now means only a refused login.
- **`BuildSource` is no longer `#[non_exhaustive]`,** like every other public enum.
- **Dependencies:** `serde_json` at least 1.0.157 (RUSTSEC-2026-0649, -0650 and -0659; corridor decodes untrusted
  frames with it) and `serde` at least 1.0.230 (1.0.229 was yanked); `p521` and `ecdsa`, through `russh`, at their
  fixed versions in the lock file.
- **The app's remote side stopping is told apart:** a bridge that exits 0 after its HELLO (its endpoint closed its
  side) is `LinkLoss::RemoteSideClosed`, "the app's remote side closed the connection", where it read "the bridge ended
  (exit status 0)".
- **`State::WaitingForRemoteSide`** (breaking: a new variant of `State`): the bridge runs on the remote and is
  reaching the app's remote side. An app can say "connected to the machine, waiting for the app on it";
  `go_offline()` stops the wait.
- **An endpoint that never answers is given up on:** the bridge waits 15 s for the endpoint's HELLO, then answers
  `no_answer`, saying what came (nothing, or so many bytes). The client retries it as `LinkLoss::NoAnswer`, its calls
  failing with `EndpointUnavailable`, where it used to wait until its keep-alive gave up ("the bridge stopped
  answering"). A server that waits for something else first, as an HTTP server does, is one.
- **Fixed:** a missing bridge whose start command closed its input before its exit came is still installed, no longer
  retried as a lost link. A login shell whose rc files print no longer fails the first install with "no bridge for …":
  the platform is the last line `uname -sm` prints.

## 0.4.0

Versions as a range, and errors that say what is wrong with an endpoint and what to do about it. An app's client and
its remote side can now be released apart.

- **`Protocol::COMPATIBLE`:** the oldest version of the other side this side works with; by default its `VERSION`, an
  exact match as before. A client and a remote side work together when each one's `VERSION` is at least the other's
  `COMPATIBLE`. The HELLO's `app` carries `compatible`; one without it is read as its exact `version`, so there's no
  new wire. A protocol whose `COMPATIBLE` is above its `VERSION` is refused.
- **Each side knows the other's version:** `HostInfo::app_version` (in `State::Connected`) on the client;
  `Ctx::client_version()` in a handler under `remote::serve` (`None` in a library endpoint, whose C ABI doesn't carry
  the client's HELLO). `HostInfo` gains a field, and is built only by corridor.
- **New errors, all final until `retry()`:**
  - `VersionMismatch { versions, fix }`: the same app outside the range, another corridor wire, or a library of another
    C ABI version. `versions` is `Versions::App` or `Versions::Corridor`; `fix` is `Fix::UpdateClient` or
    `Fix::UpdateRemote`, never both.
  - `WrongApp { endpoint, expected, found }`: another app's `NAME` at the endpoint.
  - `NotCorridor { endpoint, reason }`: what is at the endpoint doesn't speak corridor (another server on the port,
    noise on the socket, a file that isn't a library, a library without the ABI's functions or naming no app).

  Each message says what to do ("update this app", "update the app on the remote", "check the endpoint").
- **`Error::ProtocolMismatch` is now `ProtocolViolation`,** for a side that breaks the protocol (an event that doesn't
  fit its type, a malformed frame). Another version or another app no longer give it. A match that named
  `ProtocolMismatch` is renamed, and may want arms for the new errors.
- **`Endpoint` implements `Display`:** "the Unix socket ~/…", "the loopback TCP port …", "the command …", "the
  library …".
- **`remote::serve`** sends its HELLO first and closes a client of another wire, another app, or outside the range,
  logging which side is too old.
- **The bridge** tells the client `not_corridor` (was `bad_endpoint`) and, for a library of another ABI, the new
  `other_corridor` with both ABI versions.
- **Tests:** the rule over every order of the four numbers, as a table and as a property; end-to-end scenarios for
  each version case and each wrong endpoint, over every endpoint kind and transport.

Not yet: Windows remotes.

## 0.3.0

Tailscale SSH over the system's `ssh` too: a Tailscale SSH host is a machine like any other, reached by its MagicDNS
name with `Target::ssh` or `Target::direct`. No separate Tailscale route is planned (the design's §4.4).

- **The approval over the system's `ssh`:** a check-mode URL that `ssh` prints on stderr before the bridge's HELLO
  puts the client in `State::AwaitingApproval { url }`, as Direct SSH already did. One parser serves both: the first
  `https:` URL of the line, its trailing punctuation dropped; corridor never fetches it.
- **A held login isn't silence:** while a login waits for approval, the link's silence deadline doesn't run, so an
  approval that takes minutes no longer ends in a reconnect and a new URL. It runs again from the next frame.
- **Removed `Error::TailscaleUnavailable`,** which nothing produced. A match that named it drops that arm.
- **Tests:** the key and the password of a direct target, and every kind of private key, are checked to be wiped when
  dropped. CI's container `sshd` holds an account's login behind a banner with an approval URL, checked over both SSH
  transports.

Not yet: Windows remotes.

## 0.2.0

Clients on Android and iOS: corridor's own SSH client, in the app's process.

- **Direct SSH** (the `direct-ssh` feature, off by default): `Target::direct(host, user, folder)` connects with an
  SSH client inside the app's process (`russh`), for a phone, which has no `ssh` command, or a desktop app that wants
  no dependency on the system's. It logs in with `none` (a Tailscale SSH host, a check-mode approval included), the
  app's key, or the app's password, each only when the server offers it; pins host keys in corridor's own
  known-hosts file in the app's folder (`trust_host_key`, or `host_key(fingerprint)` in advance); and races a name's
  addresses (Happy Eyeballs, RFC 8305), so an address the network can't route costs 250 ms. `SshKey` generates an
  Ed25519 key, reads Ed25519 and ECDSA keys, and gives the line and the command that add it on the host. The bridge
  and its install, the wire, the states and the API above the transport are unchanged.
- **A Tailscale SSH host needs no `sshd`:** a desktop with Tailscale SSH (and Remote Login off, on a Mac) is reached
  over the tailnet, the tailnet's policy deciding who logs in.
- **`State::Reconnecting { attempt, at, why }`:** `why` says, in words to show, why the link was lost or the last
  attempt failed. A match on `Reconnecting` that names its fields without `..` needs `why` added.
- **`Update::Resubscribed`** comes once the subscription is open again on a connection that reached the bridge, not
  when the reopen is merely queued, and not after attempts that never reached it.
- **Examples:** `chat-direct` (the chat's client over a direct target, in a terminal) and `chat-android` (the same as
  a small Android app, checked on a phone over the LAN and over Tailscale).
- **CI:** builds `direct-ssh` for Android (`aarch64-linux-android`) and iOS (`aarch64-apple-ios`), and runs the
  client against a real `sshd` in a container, over the system's `ssh` and over `Target::direct`.

Not yet: the Tailscale route for desktop clients (through the `tailscale` CLI), Windows remotes.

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
