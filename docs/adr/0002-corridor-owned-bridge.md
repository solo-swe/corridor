# ADR 0002: the bridge is corridor's own

**Status:** accepted

## Context

[The design](../design.md) has each app build its own bridge from `corridor::bridge`, with its handler compiled in.
The app then builds that program for every remote platform, names the builds for corridor's rules, and gives
corridor a `Bridge` source (§3.3, §6.1). So an app that only wants to talk to its remote side has to know about a
program it never asked for, its platforms, its install and its versions. Writing the first example apps showed it:
most of their code was about the bridge, not about the app.

The bridge is a means of transport, as the SSH channel is. An app should see neither.

## Decision

### An app writes its protocol and its remote side; corridor owns everything between

The bridge becomes **one program of corridor's own**: generic, built by corridor's release for every supported
platform, installed, versioned and started by corridor, and shared by every app on a machine. It runs no app code,
except a library the app names (below). It carries the client's streams to **the app's endpoint** on the remote, and
back. Authentication stays SSH's: the bridge is only the connection between the two ends.

```mermaid
flowchart LR
  subgraph local["The user's machine"]
    APP["The app"] --> CL["corridor::Client"]
  end
  subgraph remote["Remote machine"]
    BR["corridor's bridge<br/>(one process per connection)"] --> EP["the app's endpoint:<br/>a Unix socket, a TCP port,<br/>a command, or a library"]
  end
  CL == "SSH exec channel: corridor's wire" ==> BR
```

What an app writes:

| Part | What it is |
|---|---|
| **The protocol** | the `Protocol` type, as today (`NAME`, `VERSION`, the request, reply and event types), plus its **endpoint** (below) |
| **The remote side** | whatever answers at the endpoint: for a Rust app, a handler served by `corridor::remote` |
| **The client** | `Client::<P>::connect(target)`, then calls, subscriptions and bytes, as today |

What leaves the public API: `Bridge` and its sources, `Builder::bridge`, `Builder::known_hosts` (corridor's own file,
in the app's config folder, stays as the default it is today), and `bridge::run` as an app's `main`. `Handle`, `Ctx`,
`EventSink`, `ByteSink` and `RemoteError` move to `corridor::remote`, for Rust apps serving an endpoint.

### The endpoint: the app chooses how its remote side is reached

The protocol names its endpoint, a constant:

```rust
impl corridor::Protocol for NotesLink {
    const NAME: &'static str = "notes";
    const VERSION: u32 = 1;
    const ENDPOINT: Endpoint = Endpoint::unix("~/.local/share/notes/notes.sock");
    // or Endpoint::tcp(7340), Endpoint::command(&["notes", "--corridor"]),
    // or Endpoint::library("~/.local/lib/libnotes_remote.so")
    type Call = Call; type Reply = Reply; type Subscribe = Watch; type Event = Change;
}
```

`RELEASE` goes: the app's release no longer names a file on the remote.

| Endpoint | What the bridge does | What the app's remote side does | Fits |
|---|---|---|---|
| **Unix socket** (`~/`-relative or absolute path) | connects once per connection, and splices frames both ways | listens, and speaks corridor's wire: a Rust app calls `corridor::remote::serve(listener, handler)` | a daemon that keeps running (herdr's case) |
| **TCP port**, on the loopback address only | the same, over TCP | the same | a daemon that already listens on a port, or one in another language |
| **Command** (an argument list, no shell) | runs it once per stream: the request as JSON on stdin; a call's reply as JSON on stdout; a subscription's events as JSON lines; a bytes stream's data as raw stdout | is a CLI | wrapping an existing tool |
| **Library** (a shared library's path) | loads it once per connection, and calls it through corridor's C ABI | exports that ABI: a Rust app with `corridor::remote::export!(NotesLink, Handler)` | an app whose state lives in files or a database its library reads |

- **Socket endpoints speak the same wire** as the SSH channel (design §5), so the bridge only splices bytes after the
  handshake: flow control, limits and errors stay end to end, and the bridge adds no copy of its own. A daemon in
  another language implements the documented wire.
- **The handshake:** the client's HELLO names the endpoint and the app. The bridge checks the endpoint against its
  pattern, reaches it, and for socket endpoints sends its own HELLO to it. The endpoint's HELLO answers with the app's
  `NAME` and `VERSION`, and the bridge passes it back with the remote machine's details. A mismatch is
  `ProtocolMismatch`, as today. An endpoint that isn't there is a new error, `EndpointUnavailable { reason }`, and is
  retryable: a daemon may start later.
- **Command endpoints:** a failing command (exit other than 0) ends its stream with a `RemoteError`. That error is
  the command's last stderr line if it parses as `{code, message, retryable}`, else `command_failed` with that line.
  A canceled stream sends the process `SIGTERM`. The 64-stream limit bounds the processes.
- **No UDP endpoint:** a datagram can't carry a message of up to 4 MiB, a bytes stream or flow control, and TCP
  serves the same apps. One can be added later, if an app needs it.
- **Library endpoints** are the only case where the bridge runs app code in its process. The ABI is versioned
  (`corridor_abi_version`), and blocking calls run on threads of their own.

### Installed: embedded first, then downloaded on the remote, then downloaded by the client

corridor's release builds the bridge for every supported platform (Linux x86-64 and arm64 with musl, macOS arm64
and x86-64) and publishes the builds with a `SHA256SUMS`. **The sums are compiled into the client** of that
release, so every source below is checked against what the client itself expects, never against what a server says.

The client tries three sources in order:

1. **Embedded:** the most common builds, Linux x86-64 and arm64, ship inside the client (a companion crate, on by
   default) and are uploaded as today (design §6.2).
2. **Downloaded on the remote:** fixed commands fetch the build for the remote's platform from corridor's release
   with `curl` or `wget`, into a `.part` file, checked with the compiled-in sum. This needs the remote to have internet
   access, and sends nothing over the user's link.
3. **Downloaded on the client, then uploaded:** the client fetches the same file with the system's `curl`, checks it,
   caches it, and uploads it.

Every path ends the same way, with a `.part` file checked against its sum, run once with `--version`, and renamed.
`Installing` reports each source as it is tried. When all three fail, the result is `InstallFailed`, giving each
source's reason, or `UnsupportedPlatform` when corridor has no build for the platform.

- **One bridge per corridor version per machine**, shared by apps: `~/.local/share/corridor/bridge-<version>`,
  pruned to the 3 most recently used. The start command and the install commands stay fixed strings, with only
  corridor's own version in them.
- **The client starts exactly its own corridor version's bridge.** The wire version in the HELLO still guards
  mismatches.
- **The system `curl`** on the client, as with the system `ssh`: no HTTP or TLS dependency in corridor.

### Security changes (design §8)

| Rule | Change |
|---|---|
| What's installed is what was released | stronger: every source is checked against sums compiled into the client |
| No command built from untrusted strings | kept: the endpoint comes in the HELLO, as data, checked against its pattern; a command endpoint is run as an argument list, never through a shell |
| The bridge can do only what its handler does | becomes: the bridge only reaches the endpoint the client's protocol names, and runs no app code unless that endpoint is a library |
| No port forwarding through corridor | **changes:** a TCP endpoint reaches a loopback port, which is what a local forward does, outside sshd's `AllowTcpForwarding` (a user with a shell could do the same with `nc`). The loopback-only rule and the port in the protocol keep it narrow. |
| The remote downloads (new) | over HTTPS from corridor's release only, the URL fixed in the client, the file checked against the compiled-in sum |

## Consequences

- **An app's code shrinks** to its protocol, its remote side and `connect`. Both examples drop their install code.
- **The repository becomes a workspace:** the library `corridor`, the program `corridor-bridge`, and the companion crate
  of embedded builds. corridor's release CI builds and publishes the bridges before the crates, because the sums
  go into the client.
- **Most of today's code stays.** The client is unchanged but for the install sources and the HELLO. The stream
  machinery in `bridge/serve` serves socket endpoints for Rust apps (`corridor::remote::serve`), and command and library
  endpoints inside the bridge.
- **Bulk throughput** (COR-19) moves: with socket endpoints the bridge splices instead of re-framing, which removes
  the copies the profile found.
- **`Target::local`** keeps working for tests and a developer's machine: corridor's own tests start the workspace's
  bridge build through a hook that isn't public.

## Open questions

1. **The library endpoint needs `unsafe`** (loading a shared library and calling across the C ABI), and the crate
   forbids it. No crate makes it safe: `libloading` and `dlopen2` mark loading `unsafe`, since a library's
   initializers run and a symbol's type can't be checked; `abi_stable` checks layouts at load, but only between Rust
   libraries built with it, which would shut out C and other languages. The proposal:
   - **`libloading`**, as a dependency of the bridge program only, never of the `corridor` library;
   - **all `unsafe` in one module**, the program's `src/library.rs`, under `#![allow(unsafe_code)]` with its reason, while
     every other module keeps `forbid`;
   - **a safe interface out of it:** `Library::open(path)`, and `call`, `subscribe` and `read` taking byte slices and
     returning owned buffers. The module does the ABI-version check, the null checks and the freeing through the
     library's own `corridor_free`, so no pointer or lifetime crosses its boundary;
   - **`corridor::remote::export!`** generates the app's side of the ABI, so its `unsafe` is in code corridor writes
     and tests.

   **Decided** as proposed (the design's §3.3 and §3.4, and `docs/corridor.h`), with these details:
   - the ABI has one set of functions per stream (open, next, cancel, close), with the requests, replies and events as
     JSON, so a library in C needs no knowledge of corridor's wire;
   - the program's crate denies `unsafe_code` rather than forbidding it, since a crate-wide `forbid` can't be lifted
     for one module;
   - the `corridor` crate passes the program's loader into its relay, so it has no `unsafe` and no `libloading`;
   - the tests reach a real exported library through the bridge's relay running in the test's own process, a
     transport that isn't public.
2. **The embedded builds' size:** about 2 MiB each after stripping, so about 4 MiB in the companion crate, under
   crates.io's 10 MiB. A feature turns them off for apps that don't want the weight.