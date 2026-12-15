# corridor: a Rust library for an app's link to its remote side over SSH

**Status:** accepted. §11 records the decisions, §12 the implementation tasks. This document describes the library
on its own: it knows nothing of any app that uses it. Its first user is
[atm](https://github.com/solo-swe/agentic-task-manager), whose use of it is in atm's
[atm over corridor](https://github.com/solo-swe/agentic-task-manager/blob/main/docs/remote-bridge-design.md).

## 1. In short

corridor is a Rust library for an app that talks to something on another machine. The app declares the messages it
exchanges with its remote side, and where that side listens, and corridor takes care of the rest:

- **connecting over SSH**, with the user's own setup (keys, the agent, `~/.ssh/config`, known hosts), or with
  corridor's own SSH client on a phone (§4.5); a machine running **Tailscale SSH** is reached either way at its
  tailnet name, logging in on the tailnet's word and asking for the user's approval in a browser when its policy
  says so (§4.4);
- **its own bridge** on the remote machine, one generic program shared by every app there: corridor installs it,
  keeps it at corridor's version, and starts it. The bridge reaches the app's **endpoint** and carries the streams
  to it;
- **one connection per machine** carrying many logical streams (calls, subscriptions, bytes), with flow control;
- **a dropped connection**: corridor notices, backs off, reconnects, and tells the app what was lost.

The app writes neither SSH nor installer code, and never sees the bridge. Its whole contract with corridor is a
protocol type, which names its endpoint, and the remote side that answers there: for a Rust app, a handler served
by `corridor::remote::serve`.

```mermaid
flowchart LR
  subgraph local["The user's machine"]
    APP["The app"] --> CL["corridor::Client"]
    CL -- "stdin / stdout pipes" --> SSH["ssh child process<br/>(OpenSSH)"]
  end
  subgraph remote["Remote machine"]
    SSHD["sshd, or tailscaled<br/>(Tailscale SSH)"] -- "the channel's stdin / stdout" --> BR["corridor's bridge<br/>(one process per connection)"]
    BR -- "corridor's wire" --> EP["the app's endpoint: a Unix socket"]
    subgraph SIDE["the app's remote side"]
      EP --> SERVE["corridor::remote::serve<br/>(frames, streams, flow control)"] --> H["the app's Handler"]
    end
  end
  SSH == "one SSH exec channel: framed streams" ==> SSHD
```

The bridge is **not a server**: it opens no port, listens on nothing and starts no daemon. `sshd` starts it for the
connection, it connects to the endpoint, passes the HELLOs, and then copies bytes both ways until either side ends
(§3.4). The endpoint is the app's own: a program that keeps running and listens where its protocol says.

### 1.1 Glossary

**The three parts.** An app that uses corridor has three parts, on two machines:

| Part | Where | What it is | Who writes it | Who installs and starts it |
|---|---|---|---|---|
| **The client** | the user's machine | the app itself, holding a `corridor::Client` per remote machine | the app | the user |
| **The bridge** | the remote machine | corridor's own program, `corridor-bridge`, the same for every app: it reaches the endpoint the client names and carries the connection to it. One process per connection, on the SSH channel's standard input and output | corridor | corridor (§6) |
| **The app's remote side** | the remote machine | the program that answers at the app's endpoint: for a Rust app, its `Handle` served by `corridor::remote::serve`; behind it, whatever the app reaches there (files, a database, a CLI) | the app | the app, or the user: never corridor |

**The terms.**

- **Remote:** the machine the client reaches. **Host** means that machine too, as in *host key* and the HELLO's
  `host` (its OS, CPU, user and home); it never means the bridge.
- **Protocol:** the one type the client and the app's remote side share, implementing `corridor::Protocol`: the
  app's `NAME`, `VERSION` and `ENDPOINT`, and its request, reply and event types (§3.1).
- **Endpoint:** where the app's remote side listens on the remote machine, named by the protocol: a Unix socket
  (`Endpoint::unix`) or a TCP port on the loopback address (`Endpoint::tcp`), which speak corridor's wire; or a
  command the bridge runs once per stream (`Endpoint::command`); or a shared library the bridge loads and calls
  through corridor's C ABI (`Endpoint::library`) (§3.4).
- **Version** is the protocol's `VERSION`, which both sides check in the HELLO against the other's `COMPATIBLE`, the
  oldest version it works with (§3.1); the **wire version** is corridor's
  own, in the preamble and the HELLO (§5). The bridge's version is corridor's: a client starts the bridge of its own
  corridor version (§6.3).
- **Target:** where a client connects: an SSH destination (`Target::ssh`), an
  address reached by corridor's own SSH client, with the tailnet's word or a key or password the app gives
  (`Target::direct`, for a phone), or this
  machine (`Target::local`).
- **Route:** how a machine is reached over the system's `ssh`: `OpenSsh`, the user's own setup, so far the only one
  (§4.4). A route finds the machine, says which host keys to trust, and builds the `ssh` command.
- **Transport:** what carries the bytes: one duplex byte stream to a command on the remote. `SystemSsh` runs a route's
  `ssh`; `DirectSsh` is an SSH client in the app's process, for a phone (§4.5); `Local` runs the bridge as a child
  process, for tests and this machine (§4); `InMemory`, not public, runs the
  bridge's relay in the client's own process, for the bridge program's tests (§10).
- **Connection:** one transport's stream from a client through one bridge process to the endpoint, carrying every
  stream to that machine. A dropped connection is reconnected (§7).
- **Stream:** one request and what answers it, on a connection. Its **kind** is a **call** (one reply), a
  **subscription** (events until either side ends it) or **bytes** (raw data with flow control); a **ping** is the
  client's keep-alive (§3.1, §5).
- **Frame:** the wire's unit: a length, a kind (`HELLO`, `OPEN`, `MSG`, `DATA`, `CREDIT`, `END`, `RESET`), a stream
  ID and a payload (§5).
- **Preamble:** the bytes the bridge writes before its first frame, `\xFFCORRIDOR/3\n`, which let the client skip
  what a login shell prints first (§5).
- **HELLO:** the first frame each way, saying the wire version and the app's `NAME` and `VERSION`; the client's names
  the endpoint, and the one the client gets back carries the remote machine's details, or why the bridge couldn't
  reach the endpoint (§5).
- **Credit:** how much bytes-stream data a side may still send; the reader gives it back as the app reads (§5).
- **Handler:** the app's implementation of `corridor::remote::Handle`, which answers each request at the endpoint.
- **Install folder:** where corridor keeps a remote's bridges, `$XDG_DATA_HOME/corridor/` (default
  `~/.local/share/corridor/`), one file per corridor version, shared by every app (§6.2).
- **Start command:** the fixed command that runs the bridge from the install folder, or exits 65 when it isn't
  there, which is the one reason to install (§4, §6.2).
- **Known-hosts file:** corridor's own file of host keys the user confirmed, read after the user's own files and the
  only one corridor writes (§4.2).
- **States:** what the app watches about a connection: `Connecting`, `Installing`, `AwaitingApproval`,
  `WaitingForRemoteSide`, `Connected`, `Reconnecting`, `Offline` and `Failed` (§7.1).

## 2. The model: herdr mobile

[herdr mobile](https://github.com/tuan3w/herdr-mobile) reaches [herdr](https://herdr.dev) on the user's machines from
a phone. Read from its published docs (`README.md`, `docs/HOST_PROTOCOL.md`, `rust/README.md`) on 2026-12-02:

| herdr mobile does | Lesson for corridor |
|---|---|
| **One SSH exec channel per machine**, running `herdr-host serve`. It used to open a channel per command, which ran into sshd's `MaxSessions` and needed `python3`. | One channel, our own multiplexing on it. |
| **The helper is installed per exact version** (`~/.herdr-mobile/bin/herdr-host-<version>`). The start command exits 65 when the file is missing, and that is the only reason to install. A lost link is never a reason to reinstall. The helper keeps the 3 newest versions. | Same rule: version in the file name, "missing" as its own exit code, old versions pruned. |
| **The remote downloads the helper** from the app version's GitHub release, checks it against `SHA256SUMS`, runs it for `--version`, and renames it into place. Without it (no build for the CPU, offline, GitHub blocked), the app falls back to slower paths and says so. | Install is the weak spot: it needs curl and internet on the remote. §6 proposes uploading from the client instead. |
| **A magic preamble** (`\xFFHERDR-HOST/1\n`) before the first frame. The client skips whatever a login shell prints first, up to 64 KiB. stdout is moved to a private descriptor so a stray print can't corrupt a frame. | Same. |
| **Frames:** `len · kind · stream · payload`, with kinds HELLO, OPEN, MSG, DATA, CREDIT, END and RESET. Odd stream IDs belong to the client. There is a 1 MiB credit window per stream direction, and interactive frames go before bulk ones. | Same shape (§5). |
| **A HELLO each way:** the protocol version, the host (OS, CPU, user, home), and each service's availability with a reason. | Same. The app's own protocol name and version ride in it. |
| **Pipelined start:** the client sends HELLO, OPEN and its first request in one burst, which saves two round trips. | Same. |
| **Security:** the helper runs as the SSH user, never root. It opens no port and lives only as long as its channel. Every client string is validated. Its only writes are inside its own folder. Host keys are pinned on first use, and a changed key is a hard stop. | corridor's own rules (§8). The bridge reaches only the endpoint the protocol names. |

herdr mobile is GPL-3.0 and corridor is to be Apache-2.0. **corridor takes the ideas from its docs, never its code.**

## 3. The API

> [!NOTE]
> **What corridor provides, and what is an example.** The code in this section is a sketch of the API.
> Everything under `corridor::` is the **library's**: the `Protocol` trait, `Endpoint`, `Client`, `Target`,
> `remote::serve`, the `remote::Handle` trait, `Ctx`, `EventSink`, `ByteSink`, `RemoteError` and the connection
> states. Everything else is **an example of what an app writes**, for an imaginary notes app: `NotesLink`, the
> `Call`, `Reply`, `Watch` and `Change` enums, and `Handler`. The examples bind nothing.

### 3.1 The protocol: one type the client and the remote side share

corridor provides the `corridor::Protocol` trait. Each app implements it once, in a crate both halves depend on. For
example:

```rust
use corridor::Endpoint;
use serde::{Deserialize, Serialize};

pub struct NotesLink;

impl corridor::Protocol for NotesLink {
    /// The app's name; checked in the HELLO
    const NAME: &'static str = "notes";
    /// The app's own protocol version; checked in the HELLO
    const VERSION: u32 = 3;
    /// The oldest version of the other side this one still works with; `VERSION` when left out
    const COMPATIBLE: u32 = 2;
    /// Where the app's remote side listens on the remote machine (§3.4)
    const ENDPOINT: Endpoint = Endpoint::unix("~/.local/share/notes/notes.sock");

    type Call = Call;        // a request with one answer
    type Reply = Reply;
    type Subscribe = Watch;  // a request with a stream of events
    type Event = Change;
}

#[derive(Serialize, Deserialize)]
pub enum Call { Notebooks, Notes { notebook: String }, Attachment { note: String, name: String } }
#[derive(Serialize, Deserialize)]
pub enum Reply { Notebooks(Vec<Notebook>), Notes(Vec<Note>) }
#[derive(Serialize, Deserialize)]
pub enum Watch { Notebook { notebook: String } }
#[derive(Serialize, Deserialize)]
pub enum Change { NoteChanged { id: String }, NoteDeleted { id: String } }
```

There are three kinds of stream:

| Kind | Opened by | Shape | Example |
|---|---|---|---|
| **call** | client | one request, one reply, end | a notebook's notes; saving a note |
| **subscription** | client | one request, events until either side ends it | a notebook's changes, from a file watcher on the remote |
| **bytes** | client | one request, then raw data with flow control, end | an attachment, a large file |

Streams opened by the remote side aren't needed: anything it wants to say goes on a subscription the client opened.

`NAME` must match `^[a-z0-9][a-z0-9.-]{0,63}$`, and the endpoint its own pattern (§3.4); a protocol outside them is
refused when the client is built, with `ProtocolViolation`.

**Versions: a range, and which side to update.** An app's client and its remote side are released apart: the app on
the user's machine updates on its own schedule, the remote side on the remote's. So each side says what it is and
what it still works with:

- `VERSION` is the side's own protocol version; `COMPATIBLE` is the oldest version of the *other* side it works with,
  at most `VERSION`. It defaults to `VERSION`: exact versions only, until the app says more. A protocol whose
  `COMPATIBLE` is above its `VERSION` is refused as `NAME` is.
- **The rule,** the same on both sides, which both apply to the same four numbers from the two HELLOs: the client
  (version *c*, compatible *c′*) and the remote side (*r*, *r′*) work together when *r* ≥ *c′* and *c* ≥ *r′*.
- **Which side to update** follows: when *r* < *c′* the remote side is too old for this client, so the user updates
  the remote side; when *c* < *r′* this client is too old for the remote side, so the user updates this app. Both
  can't hold at once (it would need *r* < *c′* ≤ *c* < *r′* ≤ *r*), so a mismatch always names exactly one side.
- **A mismatch is `Error::VersionMismatch { versions, fix }`,** with `versions` the two to show,
  `Versions::App { client, remote }`, and `fix` what the user does about it: `Fix::UpdateClient` (update this app)
  or `Fix::UpdateRemote` (update the app on the remote). It is final: the state is `Failed`, and the app calls
  `retry()` once the user has updated. Its message says it in plain words ("the remote side is version 2, and this
  app needs at least 3: update the app on the remote"), for an app that shows it as it is.
- **corridor's own wire** is versioned apart (§5). A client and its bridge are always of one corridor version (§6.3),
  but an endpoint is the app's own build, and may embed another corridor. A wire mismatch with the endpoint is also a
  `VersionMismatch`, with `Versions::Corridor { client, remote }` (the two wire versions, or for a library the two
  ABI versions, the bridge's and the library's) and `fix` naming the side with the lower one: the fix for the user is
  the same, an update of the app on that side.

**Three ways to reach the wrong thing,** each its own error, since each has its own fix, which the client can tell
apart from what the other side sends first:

| Case | How the client knows | Error | The fix |
|---|---|---|---|
| The same app, at a version outside the range (or built with another corridor) | the HELLO's `app.name` is the client's, and the versions fail the rule; or its `corridor` is another wire; or the bridge says a library is of another ABI (`other_corridor`) | `VersionMismatch { versions, fix }` | update the side `fix` names |
| corridor, but another app | the HELLO decodes, and its `app.name` isn't the client's | `WrongApp { endpoint, expected, found }` | the endpoint is set up wrong: another app is at that socket, port, command or library |
| Not corridor at all | the bridge finds no HELLO where the endpoint's first frame should be (another server on the port, noise on the socket), or a file that isn't a library, lacks the ABI's functions or names no app (`not_corridor`) | `NotCorridor { endpoint, reason }` | the endpoint is set up wrong: what is there doesn't speak corridor |

`endpoint` is the protocol's `Endpoint`, whose display says where ("the Unix socket ~/.local/share/chat/chat.sock"),
so a message can name what to check. What is left is a peer that is the right app and version but breaks the
protocol: a value that doesn't fit its types, or a frame against the wire's rules. That is a bug on one side, not a
setup to fix, and it is `ProtocolViolation { reason }`, its reason for the developer.
- **Within the range, each side knows the other's version,** to adapt what it sends: the client from
  `HostInfo::app_version` (in `Connected`), the remote side's handler from `Ctx::client_version()`.
- **A command endpoint** has no HELLO, so the bridge answers with the client's own app as today: the command checks
  the version itself, from an argument. **A library endpoint** names its `VERSION` and `COMPATIBLE` (`corridor_app`),
  and the client applies the rule.

### 3.2 The client

```rust
let remote = corridor::Client::<NotesLink>::connect(Target::ssh("me@build-box"))?;   // as `ssh` takes it: a ~/.ssh/config alias works
    // or Target::direct("studio.local", "ana", folder): corridor's own SSH, for a phone (§4.5)
    // or Target::local(home): this machine, with no SSH (§4)
    // returns at once; the connection comes up in the background, installing corridor's bridge if needed (§6)

let mut state = remote.state();             // tokio::sync::watch: Connecting, Installing, AwaitingApproval, WaitingForRemoteSide, Connected, Reconnecting, Offline, Failed (§7)
let reply = remote.call(Call::Notes { notebook: id.clone() }).await?;   // Err(LinkLost) is retryable
let mut changes = remote.subscribe(Watch::Notebook { notebook: id })?;  // changes.next().await: Event(e) | Resubscribed (§7.2)
let mut file = remote.bytes(Call::Attachment { .. })?;                  // AsyncRead, with flow control
remote.close().await;
```

- **One `Client` per remote machine.** An app with five remote folders on two machines has two clients. Cloning a
  `Client` gives another handle on the same connection, which ends when the last handle is dropped.
- **Async, on tokio.**
- **A request made before the connection is up waits for it.** The first requests go with the HELLO (§5). A request
  made while the client is `Offline` or `Failed` fails at once, with `LinkLost` or the failure's own error. A
  subscription made then waits, and opens with the next connection.
- **Dropping a request ends it:** a call's future, a subscription or a bytes stream. Its stream is reset, and the
  connection stays.
- **The app steers the connection** with `retry()` (from `Offline` or `Failed`, or now rather than after the
  backoff) and `go_offline()`. After `Failed(HostKeyUnknown { fingerprint })`, once the user has confirmed the
  fingerprint, `trust_host_key(&fingerprint).await?` pins the key and connects again (§4.2), in corridor's own
  known-hosts file in the app's config folder.
- **Nothing to configure about the bridge.** corridor installs, versions and starts it (§6); the app names only its
  target and, in its protocol, its endpoint.
- **Errors** form a closed set: `LinkLost` (retryable), `InvalidTarget { reason }` (`Client::connect` refuses the
  target before any connection: a destination, host or user that could be an option, or no home folder for the
  known-hosts file), `HostKeyUnknown { fingerprint }`, `HostKeyChanged`, `AuthFailed { reason }` (the login was
  refused), `UnsupportedPlatform { os, arch }`, `InstallFailed { reason }`,
  `VersionMismatch { versions, fix }` (versions outside each other's range, or another corridor wire at the
  endpoint, with the side to update), `WrongApp { endpoint, expected, found }` (another app's `NAME` at the
  endpoint), `NotCorridor { endpoint, reason }` (what is at the endpoint doesn't speak corridor),
  `ProtocolViolation { reason }` (a value that doesn't fit the protocol's types, a frame against the wire's rules, or
  a protocol outside its patterns: a bug; the four §3.1), `EndpointUnavailable { reason }` (retryable: nothing answers at the
  endpoint yet), `Remote(RemoteError)` from the handler, `TooLarge` and `Canceled` (the client was closed). A bytes
  stream reports them as an `io::Error` that carries the `Error`.

### 3.3 The remote side

A Rust app serves its endpoint with corridor's remote half. `corridor::remote::serve` and the `Handle` trait are the
library's; `Handler` and its bodies are the app's:

```rust
let listener = tokio::net::UnixListener::bind(home.join(".local/share/notes/notes.sock"))?;
corridor::remote::serve::<NotesLink, _>(listener, Handler::new()).await?;   // serves each connection the bridge opens

impl corridor::remote::Handle<NotesLink> for Handler {
    async fn call(&self, call: Call, ctx: &Ctx) -> Result<Reply, RemoteError> { … }
    async fn subscribe(&self, watch: Watch, sink: EventSink<Change>, ctx: &Ctx) -> Result<(), RemoteError> { … }
    async fn bytes(&self, call: Call, out: ByteSink, ctx: &Ctx) -> Result<(), RemoteError> { … }
}
```

`serve` accepts connections until the listener fails, and serves each in a task of its own: the HELLO, the streams,
flow control and the size limits. The handler sees typed requests, never bytes. The app keeps the process running,
and decides who may reach the socket (§8): the bridge runs as the SSH user, so a socket only that user can open
is enough.

The listener is a `UnixListener`, or a `TcpListener` for an `Endpoint::tcp` (the sealed trait `remote::Listener`
has both). `serve` refuses a TCP listener that isn't bound to a loopback address, before it accepts anything: the
bridge connects to nothing else, and a port open to the network would let anyone reach the app's remote side.
Unlike a Unix socket, a loopback port is open to every local user, so an app that can use a socket should.

- **One handler, every connection and stream:** the handler is shared by every connection (one per client), and
  each stream runs in a task of its own, so a slow call doesn't hold up another. A
  stream the client cancels (`RESET`, or `END` on a subscription) drops the handler's future; `Ctx` says so too, for
  work the handler started elsewhere. `Ctx::client_version()` is the client's `VERSION`, within the range (§3.1);
  `None` in a library endpoint, whose C ABI doesn't carry the client's HELLO (the client applies the range there).
- **A client outside the range** gets the endpoint's HELLO, which `serve` sends first, so it reports
  `VersionMismatch` itself; `serve` then closes that connection and logs which side is too old.
- **`subscribe` and `bytes` are optional:** a handler that offers only calls answers the others with `unsupported`.
- **`RemoteError`** is `{ code, message, retryable }`. corridor's own codes: `bad_request` (the request didn't decode
  as the protocol's type), `bad_reply` (the answer didn't serialize), `too_large` (an answer over 4 MiB) and
  `unsupported`.
- **`EventSink::send`** waits while the connection's outgoing queue is full; **`ByteSink::write`** waits for the
  client's credit (§5).

**A library endpoint** is the same handler in a crate built as a `cdylib`, exported instead of served:

```rust
corridor::remote::export!(NotesLink, Handler::new());   // the C functions of corridor's ABI (§3.4)
```

The handler expression is evaluated once, when the bridge opens the first stream. The library runs it on a Tokio
runtime of its own, on a thread of its own, in the bridge's process; each stream is a task there, and its sinks feed a
short queue that the bridge's `corridor_next` drains, so `EventSink::send` and `ByteSink::write` wait as they do over
a socket. A handler that panics ends its stream with `library_failed`; the library goes on serving others. The
generated functions are `unsafe` code in the app's crate, which the macro allows, so that crate may deny
`unsafe_code` but not forbid it.

### 3.4 The bridge and the endpoint

**The bridge's transport is the SSH channel's standard input and output.** `sshd` starts the bridge for the
exec channel (`corridor-bridge corridor`), and the bridge reads the client's bytes on stdin and writes on stdout
(moved to a private descriptor, §5). It opens no port, starts no daemon, and exits when either side ends. One
connection is one process. For one connection it:

1. writes the preamble, and reads the client's HELLO, which names the endpoint;
2. checks the HELLO's wire version and the endpoint against its pattern, and reaches the endpoint;
3. forwards the client's HELLO, with any frames the client pipelined behind it, and reads the endpoint's HELLO;
4. passes that HELLO to the client, adding the remote machine's details (`host`);
5. copies bytes both ways, untouched, until either side ends.

The endpoint speaks the same wire as the SSH channel, without the preamble, so after the HELLOs the bridge looks at
no frame: flow control, the limits, the streams and their errors stay end to end between the client and the
app's remote side. Both ends of a Unix-socket endpoint ask for 64 KiB send and receive buffers: big enough that
bulk data crosses in large pieces, small enough that a call's reply, which the endpoint sends ahead of queued bulk
frames, waits behind little that is already in the socket. A TCP endpoint keeps TCP's own buffer tuning, and both
ends set `TCP_NODELAY`, so a small frame goes at once rather than when a segment fills.

**A command endpoint** speaks no wire, so it is the one case where the bridge looks at frames. It finds the
program (a path, or a name on its own `PATH`), answers the client's HELLO itself, with the client's own app (a
command has no HELLO, so its version is the app's to check, in an argument say) and `host`, and serves the streams
with corridor's remote side, as `remote::serve` would. Each stream runs the program once, as an argument list and
never through a shell, the stream's kind (`call`, `subscribe` or `bytes`) its last argument and the request as JSON
on its standard input:

- **A call's reply** is the command's whole standard output, as JSON (at most 4 MiB); output that isn't JSON ends
  the call with `bad_reply`.
- **A subscription's events** are its lines of output, each JSON (at most 4 MiB); a line that isn't ends the stream
  with `bad_event`.
- **A bytes stream's data** is its raw output, under flow control: while the client has given no credit, the bridge
  stops reading, the pipe fills and the command blocks.
- **An exit other than 0** ends the stream with a `RemoteError`: the last line of its standard error if that is
  `{"code", "message", "retryable"}`, else `command_failed` with that line (or with the exit status, if it printed
  nothing). The bridge keeps the last 4 KiB of standard error.
- **A canceled stream** (`RESET`, `END` on a subscription, or the connection gone) sends the command `SIGTERM`; the
  bridge reaps it. The 64-stream limit bounds the processes.

**A library endpoint** speaks no wire either: the bridge loads the shared library once per connection and serves the
streams itself, as for a command, calling the library for each. It is the one endpoint whose code runs in the
bridge's process. The bridge answers the client's HELLO with the app the library names (`corridor_app`), which the
client checks as it checks a socket endpoint's.

- **corridor's C ABI** is versioned and small, one set of functions per stream ([`corridor.h`](corridor.h)):

  | Function | Does |
  |---|---|
  | `uint32_t corridor_abi_version(void)` | the ABI's version, now 1; the bridge calls it first, and nothing else if it isn't its own |
  | `const uint8_t *corridor_app(size_t *len)` | the app, `{"name", "version", "compatible"}` (a missing `compatible` is `version`), in a buffer the library keeps |
  | `corridor_stream *corridor_open(uint32_t kind, const uint8_t *request, size_t len)` | opens a call (1), subscription (2) or bytes stream (3) with its request as JSON; returns at once |
  | `int32_t corridor_next(corridor_stream *, uint8_t **data, size_t *len)` | blocks until the stream's next item: `END` (0), `REPLY` (1), `EVENT` (2), `DATA` (3) or `ERROR` (4, `{"code", "message", "retryable"}`), its buffer the bridge's |
  | `void corridor_cancel(corridor_stream *)` | cancels it, from any thread, also while `corridor_next` blocks, which then returns `END` soon |
  | `void corridor_close(corridor_stream *)` | frees it, once no `corridor_next` runs |
  | `void corridor_free(uint8_t *data, size_t len)` | frees a buffer `corridor_next` gave |

  Cancel and close are two calls so that a stream is never freed while another thread blocks in it.
- **Blocking calls run on threads of their own** (the runtime's blocking pool), one `corridor_next` at a time per
  stream. A bytes stream asks for its next piece only when the client has credit, so a library that produces faster
  waits in `corridor_next`, which is its flow control.
- **Safe on the bridge's side:** the `corridor` crate has no `unsafe`; it serves the streams through two traits
  (a loaded library, and one of its streams) with byte slices in and owned buffers out. The `corridor-bridge` program
  implements them in one module, its only `unsafe` code, with `libloading`: it checks the file is there, loads it,
  checks the version, copies each buffer and gives it back to `corridor_free` at once, so no pointer or lifetime
  leaves that module. A library is never unloaded: its threads may outlive any stream, and the process ends with the
  connection anyway.
- **What goes wrong:** a reply or an event that isn't JSON ends the stream with `bad_reply` or `bad_event`; one over
  4 MiB with `too_large`; an item the ABI doesn't have, or of the wrong kind, with `library_failed`; the library's
  `ERROR` with its own code.

| What goes wrong | What the bridge does | What the client sees |
|---|---|---|
| The client's HELLO is missing, malformed, of another wire, or names no endpoint or an endpoint outside its pattern | exits 70, the reason on stderr, before any HELLO | `ProtocolViolation` with that reason (a client and its bridge are one corridor version, so this is a bug) |
| Nothing answers at the endpoint, or it closes before its HELLO; or a command's program or a library's file isn't there | sends a HELLO with `error.code = "endpoint_unavailable"`, then exits 69 | `EndpointUnavailable`, retryable: open streams fail with it, and the client reconnects after a backoff |
| The endpoint takes the connection and sends no HELLO within 15 s (a stuck or busy app's remote side, or a server that waits for something else first, as an HTTP server waits for a request's line end) | sends a HELLO with `error.code = "no_answer"`, saying what came (nothing, or so many bytes, not a whole frame), then exits 69 | `EndpointUnavailable`, retryable, as above; `Reconnecting` says `LinkLoss::NoAnswer`. Silence doesn't prove it isn't corridor, so it isn't `NotCorridor` |
| The endpoint doesn't speak the wire (its first frame isn't a HELLO, or doesn't decode); or a library's file doesn't load as one, lacks one of the ABI's functions or names no app | sends a HELLO with `error.code = "not_corridor"`, then exits 69 | `NotCorridor` |
| A library of another ABI version | sends a HELLO with `error.code = "other_corridor"` and the two ABI versions, then exits 69 | `VersionMismatch` with `Versions::Corridor`, the side with the lower ABI to update |
| The endpoint is another app | passes its HELLO on | `WrongApp`, the client's own check |
| The endpoint's version is outside the client's range, or the client's outside the endpoint's, or the endpoint speaks another wire | passes its HELLO on | `VersionMismatch` with the side to update, the client's own check (§3.1) |

**The endpoint, named by the protocol, is where the app's remote side listens:**

| Endpoint | Pattern | What the bridge does | What the app's remote side does |
|---|---|---|---|
| **Unix socket**, `Endpoint::unix(path)` | starts with `/` or `~/` (the SSH user's home); at most 255 bytes; parts of letters, digits, `.`, `_`, `-` and spaces, none empty, `.` or `..` | connects once per connection | listens and speaks the wire: a Rust app calls `corridor::remote::serve(listener, handler)` |
| **TCP port**, on the loopback address only, `Endpoint::tcp(port)` | a port, 1 to 65535 | connects once per connection to `127.0.0.1:<port>`, else `[::1]:<port>`, and never to another address | listens on a loopback address and speaks the wire: `corridor::remote::serve(listener, handler)` with a `TcpListener`, refused on any other address |
| **Command**, `Endpoint::command(&[program, args…])` | the program a path as for a Unix socket, or a name of letters, digits, `.`, `_` and `-` not starting with `-`; at most 32 arguments of at most 1024 bytes each, no control characters | runs it once per stream, as an argument list: the request as JSON on stdin, the answer on stdout (above) | is a CLI |
| **Library**, `Endpoint::library(path)` | a path as for a Unix socket | loads it once per connection and calls it through corridor's C ABI (above) | exports that ABI: a Rust app with `corridor::remote::export!` (§3.3) |

The HELLO carries the endpoint as data (`{"unix": "~/…"}`, `{"tcp": 7340}`, a number and never an address,
`{"command": ["notes", "--corridor"]}`, or `{"library": "~/…"}`); the bridge checks it against its pattern again, and
nothing in it goes through a shell.

Rejected for corridor itself: the bridge as a network server (a TCP port on the remote, its own authentication,
a firewall's say), and one SSH command per request (a process per call, no subscriptions, sshd's `MaxSessions`, the
way herdr moved away from).

**What this means for the remote's operating system.** The remote needs:

| Need | Linux | macOS | FreeBSD and others | Windows |
|---|---|---|---|---|
| An SSH server that runs exec commands with stdin and stdout | OpenSSH | OpenSSH (Remote Login) | OpenSSH | OpenSSH Server (a Windows feature) |
| A POSIX `sh` for the fixed start and install commands (§6.2) | yes | yes | yes | no: `cmd` or PowerShell, so a second set of commands |
| A build of corridor's bridge | musl, x86-64 and arm64 | arm64 and x86-64, signed | possible | possible |
| Unix sockets, for a socket endpoint | yes | yes | yes | yes (`AF_UNIX`), but not in the first version |
| A file watcher, if the app's subscriptions use one | inotify | FSEvents | kqueue | `ReadDirectoryChangesW` |

So the first version supports **Linux and macOS** remotes. A Windows remote needs only the second set of start and
install commands and a build, with no change to the wire or the API (Q5). The *local* machine can be any of the
three, since each ships `ssh`.

## 4. SSH: the system's `ssh`, behind a transport trait

**Proposed: run OpenSSH's `ssh`** as a child process, one per remote machine:

```text
ssh -T -o BatchMode=yes -o ServerAliveInterval=15 -o ServerAliveCountMax=3 -o StrictHostKeyChecking=yes \
    -o UpdateHostKeys=no -o ClearAllForwardings=yes -o ForwardAgent=no \
    -o UserKnownHostsFile='"<the user's files>" "<corridor's file>"' \
    -- <target> "exec sh -c '<the fixed start command>'"
```

- `<target>` is the user's destination or `~/.ssh/config` alias, as one argument after `--`. corridor refuses one that
  is empty, starts with `-`, or has spaces or control characters (`InvalidTarget`, from `Client::connect`).
- A port other than 22 is part of the destination, as `ssh` takes it: an `ssh://` URI (`ssh://me@build-box:2222`,
  OpenSSH 7.7 and later) or a `Port` in the user's `~/.ssh/config` alias. `Target::ssh` has no port parameter of its
  own: it would be `-p`, which overrides the user's config, and a second way to say what the destination already
  says. Direct SSH, which reads no config, has one (§4.5).
- The user's known-hosts files are those `ssh -G <target>` reports, with OpenSSH's default when it can't say. Each
  path is quoted, since corridor's own may have spaces (`Application Support`).
- `UpdateHostKeys=no` keeps `ssh` from editing the user's files. No forwarding of ports, the agent or X11 (§8).
- The start command goes through `sh -c`, so a login shell other than a POSIX one (fish, csh) still runs it.

The start command runs the bridge from its install folder (§6.2), or exits 65 when it isn't there:

```sh
d=${XDG_DATA_HOME:-}; case $d in /*) ;; *) d=$HOME/.local/share ;; esac; \
d=$d/corridor; p=$d/bridge-<corridor version>; [ -x "$p" ] || exit 65; exec "$p" corridor
```

| | System `ssh` (proposed) | A Rust SSH crate (`russh`) |
|---|---|---|
| The user's `~/.ssh/config` (aliases, `ProxyJump`, `Include`, `Match`, ports, identity files) | all of it, for free | parsed again by corridor, partly; `ProxyJump` and `Match` are real work |
| The agent, hardware keys (FIDO, Secure Enclave, 1Password's agent) | as the user's terminal does | the agent protocol only; each key type corridor's to support |
| Known hosts | OpenSSH's files, and corridor's pinning on top (§4.2) | corridor's entirely |
| Platforms | macOS and Linux always have it; Windows 10 1809+ ships OpenSSH | everywhere, including a phone or a sandbox |
| Several channels, port forwarding | a new process each (or `ControlMaster`); corridor needs only one | native |
| Password and keyboard-interactive (2FA) | needs `SSH_ASKPASS` wired to the app (Q4) | native, with the app's own prompt |
| Dependencies | none | `russh` and its crypto crates |

A desktop app's users already have SSH set up for their terminal, and the app should reach every host their terminal
reaches. A phone app has no `ssh` binary, so it has to carry a library. **The `Transport` trait** keeps that door
open: corridor talks to a `Transport` that opens one duplex byte stream to a command on the remote. The first
implementations:

- `SystemSsh`, as above;
- `Local` (`Target::local(home)`), which runs the bridge as a child process with no SSH, for tests and for the
  developer's own machine. It runs a command as `sshd` would, with `sh -c`, in a home of its own and with no
  environment but `PATH`, so it needs a POSIX `sh`, as a remote does.

- `DirectSsh` (`Target::direct`), an SSH client in the app's process, for a phone, which has no `ssh` binary
  (§4.5). It touches neither the wire nor the API beyond its own `Target`, so the API keeps no assumption that
  `ssh` or `~/.ssh` exists (§11, decision 1).

### 4.1 Authentication

- **Keys and the agent only in the first version** (`BatchMode=yes`, so `ssh` never waits on a prompt the app can't
  show). A host that asks for a password fails with `AuthFailed`, and the app can say to set up a key and show the
  public key to copy.
- **What `ssh`'s errors mean.** Only an `ssh` that fails itself (exit 255) before the HELLO is read, from the end of
  its stderr: a changed key (`REMOTE HOST IDENTIFICATION HAS CHANGED`, `Host key for … has changed`, `POSSIBLE DNS
  SPOOFING`) is `HostKeyChanged`; `No … host key is known for` is `HostKeyUnknown`; `Permission denied` or `Too many
  authentication failures` is `AuthFailed`, with that line as the reason. Anything else (refused, not resolved, cut)
  is a network error, and is retried.
- **corridor stores no credentials.** Keys stay in `~/.ssh` and the agent, passphrases in the agent or the OS keychain
  through `ssh-agent`. corridor holds no secret in memory, on disk, or in a log. The one exception is `DirectSsh`,
  where the app hands in its own key: corridor keeps it in memory while the client lives, wipes it when dropped,
  and still writes and logs it nowhere (§4.5).

### 4.2 Known hosts: pinned on first use, a changed key is a hard stop

- `StrictHostKeyChecking=yes` always, so `ssh` never adds a key by itself.
- **An unknown host** fails with `HostKeyUnknown`. corridor then reads the key and gives the app its SHA256
  fingerprint to show. Once the user confirms (`trust_host_key`), it writes the key to corridor's own known-hosts file
  (passed after the user's in `UserKnownHostsFile`), so the user's `~/.ssh/known_hosts` is never edited. A host
  already in the user's own files connects with no question.
- **Reading the key** goes through `ssh` itself rather than `ssh-keyscan`, so the user's configuration applies
  (aliases, ports, `ProxyJump`, `HostKeyAlias`). It runs with `StrictHostKeyChecking=accept-new` into a scratch file
  of corridor's and `PreferredAuthentications=none`, so it offers no credential and the login fails: nothing runs on
  the host. `ssh-keygen -l` gives the fingerprint, the scratch file is deleted, and the line `ssh` wrote waits in
  memory for the user's confirmation of that exact fingerprint. A key that can't be read leaves the error to retry.
- **corridor's file** is the app's own: `<config folder>/<app>/corridor/known_hosts`, the config folder being
  `$XDG_CONFIG_HOME` or `~/.config` on Linux, `~/Library/Application Support` on macOS and `%APPDATA%` on Windows. It is
  written with mode 0600, and only added to.
- **A changed key** fails with `HostKeyChanged`. No reconnect, and no "accept anyway" in corridor. The app tells the
  user what to check, and the user removes the old key themselves.

### 4.3 One process, one channel

Everything goes over the one exec channel (§5), so there's no `ControlMaster` and no `MaxSessions` to run into. The
one exception is installing (§6.2), which runs `ssh` once more before the bridge starts.

### 4.4 Tailscale SSH: a machine like any other, with an approval

[Tailscale SSH](https://tailscale.com/docs/features/tailscale-ssh) lets `tailscaled` on a machine answer SSH from
the tailnet itself. The tailnet's policy decides who may log in as whom. No key is copied, and no password is asked.
A rule in *check* mode also asks the user to sign in again in a browser, and then remembers that for a period (12
hours by default).

**No route of its own.** Such a machine is reached like any SSH host, at its MagicDNS name (`mbair`, or
`mbair.tail1234.ts.net`) or its tailnet address, wherever this machine is on the tailnet:

- **`Target::ssh("ana@mbair")`**, over the system's `ssh`: `ssh` tries the `none` method first, which Tailscale SSH
  accepts on the tailnet's word, so no key or agent is needed.
- **`Target::direct("mbair", "ana", folder)`**, corridor's own client (§4.5), on a phone or a desktop: `none` first,
  as there.

The host key is pinned on first use, as for any host (§4.2, §4.5): the user confirms its fingerprint once per machine.
Tailscale SSH shows the machine's own host keys (seen on a Mac, where they are `/etc/ssh`'s), so a machine that also
runs `sshd` shows the same key either way. The machine's MagicDNS name is the one to use, not its OS host name, which
often differs (seen: a Mac named `hakans-air-2` whose MagicDNS name is `mbair`).

**Approval (check mode).** When a rule asks for a fresh sign-in, the server holds the login and sends a URL in the
SSH auth banner (seen from a phone, §4.5). `ssh` prints a banner to stderr at its default log level, and `BatchMode`
doesn't stop the login, since nothing is prompted; `DirectSsh` writes it to the start command's stderr the same way.
The client reads each stderr line before the bridge's HELLO and asks the transport whether it asks for an approval;
both SSH transports say yes for an `https:` URL (the first in the line, without trailing punctuation), and the client
enters **`AwaitingApproval { url }`** (§7.1), for the app to open on the user's click, in the system browser. Once the
user approves, the login goes on by itself, and for the policy's period later connections and reconnects need nothing.
If the user doesn't approve, it ends when the server gives up: `AuthFailed` when the server says so, else a network
error, retried. Any server could put a URL in its banner or on stderr before the HELLO; corridor never fetches it, an
`https:` one only is handed over, and the server is trusted as far as the user's login to it is (§8).

**A held login isn't silence.** Before the HELLO the client gives a silent link up after 60 s (a ping at 30 s,
§7.2), which would cut a login waiting for the user. So while the client is in `AwaitingApproval` the link's silence
deadline doesn't run; it starts again with the next frame (the HELLO). How long Tailscale holds an unapproved login
isn't known (§4.5) and doesn't matter: corridor holds it as long as the server does, and the keep-alives, once logged
in, cover a dead network as before.

- **Which machines are Tailscale SSH hosts:** Linux, and macOS with the open-source `tailscaled`; the macOS Tailscale
  apps can't serve it (§4.5). A machine on the tailnet that runs its own `sshd` instead is reached the same way, at the
  same name, with a key or (over `DirectSsh`) a password.
- **What corridor doesn't do:** it runs no Tailscale library inside the app (`tsnet` is Go), runs no `tailscale` CLI,
  edits no tailnet policy, and asks for no Tailscale credentials. The tailnet is the network the user's own Tailscale
  gives.
- **Considered and left out** (CR-48): a `Tailscale` route over the `tailscale` CLI, with the tailnet's machine list
  for an app's picker, its host keys trusted with no question, `tailscale nc` for userspace networking, and a target
  that picks the route by itself. Each is a convenience over what works above, and together they would add a CLI to
  run and parse and their own security rules. They can come as another `Route` (below) if an app needs them.

**Routes.** `SystemSsh` builds its `ssh` command from a `Route`: how a machine is reached, which host keys to trust,
and what `ssh`'s errors mean. `OpenSsh` (§4.1, §4.2) is the one route; other networks (a cloud provider's own SSH
such as `gcloud compute ssh`, or the Tailscale route left out above) would be more, each finding machines, vouching for keys or
not, and building an `ssh` command, with neither the wire nor the app's code changing.

### 4.5 Direct SSH: corridor's own SSH client, for a phone

A phone has no `ssh` to run. **`DirectSsh`** is a third transport: an SSH client inside the app's process
([`russh`](https://github.com/warp-tech/russh), with `ring` and without RSA, behind the cargo feature `direct-ssh`,
off by default; ADR 0003). The use case is a mobile build of an app (a Tauri app on Android, later iOS) reaching the
same app's desktop build on a Mac, or a Linux machine, over the LAN or a tailnet. Everything above the transport is
unchanged: the wire, the bridge and its install, the states, the errors and the rest of the API.

**What the user gives, and what corridor works out.** As in herdr mobile, whose docs (§2) are the model here too, the
user enters a host, a user name and a port (22 by default), and nothing else is required. corridor tries the ways in
by itself, in order (below): a Tailscale SSH host lets the user in on the tailnet's word, asking for a browser
approval when its policy says so; any other host takes the app's key, or a password, which the app holds.

```rust
let target = Target::direct("studio.local", "ana", app.data_dir())   // host, user, the app's folder (known hosts)
    .port(22)                                                         // the default
    .key(key)                                                         // optional: an SshKey the app keeps
    .password(password);                                              // optional: a password the app keeps
let remote = corridor::Client::<NotesLink>::connect(target)?;

let key = corridor::SshKey::generate()?;                      // Ed25519, made on the phone, kept by the app
key.public_line("notes on Ana’s phone")?;                     // `ssh-ed25519 AAAA… notes on Ana’s phone`
key.authorized_keys_command("notes on Ana’s phone")?;         // the line to run on the host once, to add it
```

`Target::direct` gives a `DirectTarget`, whose `port`, `key`, `password` and `host_key` exist only there; it converts
into a `Target`, and `Client::connect` takes either (`impl Into<Target>`). Its `Debug` shows the key's fingerprint and
never the password.

**What it reads, and what it doesn't.** `Target::direct` takes a host (a name or an address), a user name, a folder
the app owns, and optionally a port, a key and a password. It reads no `~/.ssh/config`, no agent and no user's
known-hosts files: a phone has none, and on a desktop `Target::ssh` is the way to the user's own setup. The host and
the user go through the same check as an `ssh` destination (§4).

**The connection.** One `russh` session per `Client`, with an exec channel per command: the start command, and, when
installing, the install's commands on the same session, so an install costs no second login. Keep-alives every 15 s,
3 missed ending the session (as `ServerAliveInterval=15`, `ServerAliveCountMax=3`). corridor requests no pty, no
agent forwarding, no X11 and no port forwarding, and opens no channel but its exec channels. A session that ends is a
lost link (§7), and the next connect opens a new one. A name's addresses are raced as RFC 8305 ("Happy Eyeballs")
says: in the resolver's order with their families alternating, the next started 250 ms after the last or as soon as
it fails, the first to connect winning; so an address the network can't route (often an IPv6 one a LAN name also
gives) costs 250 ms, not the attempt. Reaching the server (the TCP connection and the key exchange)
and opening a channel are each held to 15 s, and a session that doesn't open a channel in time is given up; a login
isn't held to a time, since it may wait for the user's approval. A command's channel goes to the client at once, and
the session's connect and login run behind it, so a client whose login waits still closes or goes offline when the
app says so. A login the user has to act on (refused, an unknown or changed host key) ends that channel, and the
transport says why, as `ssh`'s stderr does for `SystemSsh` (§4.1).

**Logging in.**

- **The methods, in order**, each tried only when the server offers it:
  1. **`none`.** A Tailscale SSH server accepts it on the tailnet's word: no key, no password (Tailscale's docs:
     "using the SSH authentication type `none`"). This is how a Tailscale host is recognized, with nothing for the
     user to choose. Any other server refuses it, listing the methods it would take.
  2. **The key**, when the app gave one.
  3. **The password**, when the app gave one: what a Mac's Remote Login takes with nothing set up, the user's own
     login password.

  A server that takes none of them fails with `AuthFailed`, its reason naming the methods the server offered (`the
  server takes publickey, password`), so the app can say what to set up (`publickey` only: add the key; `password`
  only: give the password). A server that closes the connection while logging in is a network error, retried, not a
  refusal. No keyboard-interactive (2FA) in the first version.
- **Secrets are the app's.** The key and the password come from the app, which keeps them in the platform's secure
  storage (Android's Keystore-backed storage, the iOS Keychain), per machine, as herdr mobile does. corridor writes
  them nowhere, holds them in memory for as long as a `Client` that uses them lives, wipes that memory when it is
  dropped (`zeroize`), and never logs them.
- **`SshKey`.** `generate()` makes an Ed25519 key from the system's random number generator; `to_openssh()` gives
  the private key in OpenSSH's format, unencrypted, in a string that wipes itself when dropped, for the app to store;
  `from_openssh(text, passphrase)` reads it back, Ed25519 or ECDSA (P-256, P-384, P-521), with its passphrase when it
  has one, so a user can paste a key they already use; `public_line(comment)` gives the `authorized_keys` line;
  `authorized_keys_command(comment)` gives a fixed shell line that adds it on the host
  (`umask 077; mkdir -p ~/.ssh && printf '%s\n' '<line>' >> ~/.ssh/authorized_keys`), for the user to run there once,
  from a terminal they already have; and `fingerprint()` gives its SHA256 fingerprint, for the app to show. The public
  line is the only thing in the command, and its comment can hold no quote and no control character, and at most 255
  bytes. What fails is an `SshKeyError`: `Random` (no randomness from the system), `Malformed` (not an OpenSSH
  private key), `Unsupported { algorithm }` (RSA, DSA, a security key's or another), `PassphraseNeeded`,
  `WrongPassphrase`, and `Comment`. Its `Debug` shows the algorithm and the fingerprint, never the private key.
- **How the public key reaches the desktop** is the app's otherwise: copied as above, or added by the app's desktop
  build after its own pairing step (it is the same app on both machines). corridor adds no pairing protocol. A
  password needs nothing on the desktop, so it is the quickest first connection; a key is what the app can offer
  next, so the password needn't be kept.
- **Later, a key that never leaves the keystore:** the iOS Secure Enclave and Android's Keystore sign with P-256 keys
  they don't export. `russh` signs through a `Signer` the caller gives (`authenticate_publickey_with`), so a public
  `corridor::Signer` the app implements over its keystore can come without changing the transport. Not in the first
  version (§11, decision 9).

**Known hosts.** The same rules as §4.2, in corridor's own file only: `<folder>/corridor/known_hosts`, OpenSSH's
format, written with mode 0600 and only added to. An unknown key fails with `HostKeyUnknown { fingerprint }` (the
SHA256 fingerprint, computed in the process, as `ssh-keygen -l` prints it), and the key waits in memory for
`trust_host_key` with that exact fingerprint; a key that differs from the one written is `HostKeyChanged`, a hard
stop. The host key is read in the key exchange itself, before any credential is offered, so nothing runs on the host.
An app that already knows the fingerprint (its desktop build showed it, in a QR code say) can pin it before the first
connect with `Target::direct(…).host_key(fingerprint)`: the key is then written when it matches, with no question,
and a key that doesn't match is `HostKeyChanged`.

**The remote.**

- **A Mac** with Remote Login on (System Settings, General, Sharing), or **Linux** with `sshd`. The bridge's start
  and install commands are the same fixed strings, run by the remote's `sh -c`, so nothing about the remote changes.
- **Or a Tailscale SSH host, with no `sshd` at all:** `tailscaled` answers port 22 on its tailnet address with its own
  SSH server, inside the tunnel, so a Mac with Remote Login off (and nothing listening on port 22 on any network) is
  reached over the tailnet, the tailnet's SSH policy deciding who logs in. It runs the start and install commands as
  the user, as `sshd` does, and shows the machine's own host keys. For a phone reaching a desktop this is the setup
  to recommend: no open port, no password, no key to copy, access granted and revoked in one place.
- **Installing the bridge from a phone:** the embedded builds are Linux's, so a Linux remote is installed from them,
  uploaded over the session (§6.1, source 1). A Mac downloads its build from the release itself (source 2: macOS has
  `curl` and `shasum`). The client's own download (source 3) runs the system's `curl`, which a phone doesn't have, so
  it gives way at once there; a Mac that can't reach the release's host is then `InstallFailed`, saying so. An app
  that reaches only Macs can turn `embedded-bridges` off and save the Linux builds' weight in its package.

**Routes.** A direct target is a plain address, so it works wherever the phone can open a TCP connection to the
desktop's port 22:

- **On the LAN:** a name (`studio.local`, through the phone's mDNS) or an address.
- **Over Tailscale:** the phone's Tailscale app gives the network, and the desktop is reached at its MagicDNS name or
  its tailnet address. Keys are pinned on first use as above. When the desktop runs **Tailscale SSH**, the `none`
  method is what logs in. A check-mode rule ("The SSH initialization provides a URL for signing in", in Tailscale's
  words) holds the login until the user approves in a browser. The URL comes in the SSH auth banner, while the login
  is held (seen from a phone, below); corridor also reads the session's stderr before the bridge's HELLO, since
  Tailscale's docs promise neither. The transport writes the banner to the start command's stderr, ahead of the
  command's own, as `ssh` prints one, and the client enters `AwaitingApproval { url }` as §4.4 says, over either SSH
  transport. When the desktop runs its own `sshd`, the key or the password logs in, as on the LAN.
- **Which desktops can be Tailscale SSH hosts:** Linux, and macOS only with the open-source `tailscaled`; the macOS
  Tailscale apps (App Store and standalone) can't run a Tailscale SSH server. A Mac with those apps is reached at its
  tailnet name or address through Remote Login, with the key or the password: the tailnet gives the network, the
  Mac's `sshd` the login.

**Errors.** The transport maps `russh`'s outcomes onto corridor's closed set (§3.2): a refused login is `AuthFailed`
with the methods offered; an unknown or changed host key is `HostKeyUnknown` or `HostKeyChanged`; a connection
refused, a name not resolved, a timeout or a session cut is a network error, retried with the backoff (§7.1); a key
the app gave that can't be read fails at once, from `SshKey::from_openssh`, before any connection.

**Platforms.** The `corridor` crate already builds for `aarch64-linux-android` and `aarch64-apple-ios` today; only
the transport was missing. `DirectSsh` also builds on Linux, macOS and Windows, where it is what an app uses when it
wants no dependency on the system's `ssh`, and where corridor's tests run it.

**An example, with no phone and no Tauri:** the chat example's client, as `examples/chat-direct/` (built with
`direct-ssh`), takes a direct target (`chat-direct studio.local ana`) to the chat's own `chat serve`: on its first run it generates a key, keeps it in its own folder with mode 0600 (an
example's stand-in for a keystore), and prints the command that adds it on the host; it takes a password from the
terminal when the host asks for one; then it asks for the host key's fingerprint to be confirmed, and chats. Run on a Mac against its own Remote Login, it is the phone's path end to end.

**On a phone:** `examples/chat-android/` is the same client as a small Android app, for the check by hand before the
release: the steps above as its screens (the key's command with a button that copies it, the fingerprint and the
password as dialogs, `AwaitingApproval`'s URL as a button that opens the browser). Its UI is Kotlin with plain
Android Views; its Rust half, a `cdylib` with corridor and the `jni` crate, is built by `cargo ndk` from its Gradle
build. It is a build of its own, outside corridor's workspace, so corridor has no Android code and no Android
dependency.

**What a phone does to a connection** (seen on Android 17, a Galaxy Z Fold5, against a Mac, before 0.2.0):

- **Android cuts the network of an app that leaves the screen** (`blocked=APP_BACKGROUND` in its network policy):
  locking the phone, or switching to another app, ends the session at once, and every attempt while the app is away
  fails to resolve the host. The link is lost (`Reconnecting`, "the connection to … was lost") and the backoff grows
  meanwhile. corridor doesn't watch the screen or the network; the app calls `retry()` when it comes back on screen
  and when the platform reports a network again (`ConnectivityManager`'s callback on Android), as the example does,
  and reconnects within a second rather than at the next attempt.
- **A Tailscale approval in the phone's browser** puts the app in the background, so the held login is cut too. Once
  the user approves and comes back, `retry()` logs in again, and the tailnet remembers the approval for its check
  period, so that login goes through without a second URL. An app that wants the first login itself to carry on can
  keep its network with a short foreground service while the approval waits; the example doesn't.
- **The approval URL comes in the auth banner**, while the login is held: the drop above reached the client as the
  server closing the connection while logging in, before any channel, where only a banner can carry text.
- **How long Tailscale holds an unapproved login** wasn't measured (the approval was still remembered on the tries
  meant to time it). corridor doesn't depend on it: a login isn't held to a time, and one the server drops is retried.
- **A `.local` name** gives an IPv6 link-local address the phone can't route as well as the IPv4 one; racing the
  addresses (above) makes that cost nothing.

## 5. The wire

The same shape as herdr's, written fresh:

The wire runs from the client, through the bridge, to the endpoint. The bridge writes the preamble and adds to the
HELLOs; every other byte passes through it unchanged (§3.4).

- **Preamble:** the bridge writes `\xFFCORRIDOR/3\n` first; the digit is the wire version. The client skips up to
  64 KiB before it (a login shell's motd), then fails, showing the first 200 bytes. The bridge moves its stdout to a
  private descriptor and points fd 1 at `/dev/null`, so a stray print can't corrupt the wire. The endpoint writes no
  preamble: its first bytes are its HELLO.
- **Frame:** `len: u32le` (everything after it) · `kind: u8` · `stream: u32le` · payload.

  | kind | byte | | payload |
  |---|---|---|---|
  | `HELLO` | 1 | both, stream 0, first | JSON: `corridor` (the wire version) and `app` (`name`, `version` and `compatible`: the protocol's `NAME`, `VERSION` and `COMPATIBLE`; a missing `compatible` is `version`); from the client, `endpoint` (`{"unix": path}`, `{"tcp": port}`, `{"command": [program, args…]}` or `{"library": path}`); to the client, from the bridge, `host`, the remote machine: the bridge's `version` (corridor's), and the machine's `os`, `cpu`, `hostname`, `user` and `home`, or instead of the endpoint's answer, `error` (`code`, `message`, `retryable`: `endpoint_unavailable`, `no_answer`, `not_corridor`, or `other_corridor` with `bridge` and `endpoint`, the two ABI versions) |
  | `OPEN` | 2 | client | `{ "kind": "call" \| "subscribe" \| "bytes" \| "ping", "body": … }`; odd stream IDs, increasing |
  | `MSG` | 3 | both | one serialized value (a reply, an event) |
  | `DATA` | 4 | both | raw bytes (the `bytes` kind) |
  | `CREDIT` | 5 | both | `u32le`: more flow-control credit |
  | `END` | 6 | both | `{}` or `{ "error": { "code", "message", "retryable" } }` |
  | `RESET` | 7 | both | nothing; aborts both directions |

  Only a `HELLO` is on stream 0. An unknown kind, a length shorter than the header, or a payload outside its kind's
  limits is a protocol failure, found from the header alone, before the payload is waited for.
- **Serialization:** JSON (`serde_json`), readable in a trace. Unknown fields are ignored, so a later version may add
  some. Compression can come later, as a flag bit, if a measurement asks for it.
- **Limits:** 4 MiB per `MSG` (and per `HELLO`, `OPEN` and `END`), 128 KiB per `DATA` frame, exactly 4 bytes per
  `CREDIT`, 64 open streams, a 1 MiB credit window per stream direction. Interactive streams (calls, subscriptions)
  go before bulk ones (bytes), so a download can't hold up a call; within each, frames keep their order.
- **Streams, at the endpoint:** an `OPEN` whose ID is even, not above the last, or past the 64 open is answered with
  `RESET`; one whose payload doesn't decode, with an `END` carrying `bad_request`. Only the endpoint sends `MSG` and
  `DATA` on a stream, so the client sending them, or `CREDIT` on a stream that isn't a bytes stream, resets the
  stream. Frames for a stream that is no longer open are ignored, since they may have crossed its end. A `HELLO`
  other than the first, a frame that breaks the rules above, or a client of another wire or `NAME`, or with a version
  outside the range (§3.1), ends the connection. The endpoint sends its HELLO first, without waiting for the client's, so a mismatched client
  still gets it to report the mismatch before the endpoint closes. A `ping`
  is the client's keep-alive (§7.2): the endpoint ends it at once with `END {}`, with no handler.
- **The client's side** (§3.1's three cases): a `HELLO` of another wire, with a version outside the range, or
  carrying `other_corridor`, fails the connection with `VersionMismatch`; one of another `NAME` with `WrongApp`; one
  carrying `not_corridor` with `NotCorridor`; one carrying `endpoint_unavailable` or `no_answer` is
  `EndpointUnavailable`, and the client reconnects. The bridge's preamble, which comes before its HELLO, tells the
  client the bridge runs (`WaitingForRemoteSide`, §7.1). A remote side that sends `MSG` or `DATA` a stream doesn't take, or `DATA` past its credit, has that
  stream reset and failed. One that sends a second `HELLO`, opens a stream, or sends a malformed frame loses the
  link, and the client reconnects. The client opens at most 64 streams; more requests wait for a free slot.
- **Flow control** counts `DATA` payloads only. The receiver gives credit back once the app has read half the window;
  a sender past its credit has its stream reset, and a `CREDIT` that would take the window past 1 MiB is the peer's
  error.
- **Pipelined start:** the client writes HELLO, OPEN and the first request together; the bridge forwards what came
  behind the HELLO with it, so the endpoint sees the same burst.
- **Golden vectors** in the crate's tests fix the encoding. A change to a frame's encoding or its limits changes the
  wire version, in the preamble and the HELLO: wire 3 raised `DATA` from 32 KiB to 128 KiB. A field a peer of the
  same wire may lack, with a default that keeps its old meaning, doesn't: `app.compatible`, missing, is `version`,
  which is the exact match a peer without it checks. Nor does a new `error.code` from the bridge, which is always of
  the client's corridor version. **Every wire keeps** the frame header and the `HELLO`'s `corridor` and `app.name`,
  so a peer of another wire is still told apart from one that isn't corridor (§3.1).
- **Copies:** a frame's payload is shared, not copied, between the reader's buffer and the app. The reader splits
  each frame off the block it read it into, allocating blocks that grow from 32 KiB to 256 KiB while a bulk stream
  fills them and fall back when reads are small, so an idle connection holds little. The writer gathers small frames
  into one buffer and sends a payload of 4 KiB or more from where it is, in the same vectored write. What is left
  is the copy from a `ByteSink`'s caller and the copy into the app's read buffer.

## 6. The bridge: built, installed, versioned, started

### 6.1 Built

The bridge is the workspace's `corridor-bridge` program, built for each remote platform corridor supports, and
corridor finds the build for the remote's `uname -sm` (its last line that isn't empty, as a login shell's rc files may
print first):

| Remote | Target | Notes |
|---|---|---|
| Linux x86-64 | `x86_64-unknown-linux-musl` | static, so no glibc version to match |
| Linux arm64 | `aarch64-unknown-linux-musl` | static (a Raspberry Pi, Graviton) |
| macOS | `aarch64-apple-darwin`, `x86_64-apple-darwin` (or one universal binary) | signed |
| Windows | not in the first version | (Q5) |

corridor's release builds them and publishes their SHA-256 sums, `SHA256SUMS`: a workflow started by hand with the
version builds each target (stripped, with link-time optimization, embedding no builds itself), runs it once with
`--version` where the runner can, and makes a draft GitHub release `v<version>` with the builds, named
`corridor-bridge-<target>`, and `SHA256SUMS`. The sums are committed into the client before the tag and the crates. **The sums are compiled into the
client** of that release (`src/client/install/SHA256SUMS`), so every build is checked against what the client itself
expects, never against what a server says.

The client tries its **sources** of builds in order; a source with no build for the remote's platform gives way to
the next, and so does one whose build fails a check (its reason is kept):

1. **Embedded:** the Linux builds, x86-64 and arm64, ship inside the client, in the companion crate
   `corridor-bridges`, behind the default feature `embedded-bridges` (about 2 MiB each). An app that doesn't want
   their weight turns the feature off. Built inside corridor's repository, the crate also embeds **a build for the
   machine doing the build**: its build script builds the workspace's `corridor-bridge` with a nested `cargo build`,
   into a target folder of its own, so a developer's client installs a bridge on that machine (`Target::local`) and
   on remotes of the same platform, with nothing to set up. A release build for the same platform takes its place;
   the crate from crates.io has no workspace to build from, and embeds only the release's.
2. **Downloaded on the remote:** fixed commands on the remote fetch the release's build for its platform with `curl`
   or else `wget`, from an address fixed in the client:
   `https://github.com/solo-swe/corridor/releases/download/v<version>/corridor-bridge-<target>`. Only the release's
   builds, those whose sums are in the compiled-in `SHA256SUMS`, are fetched. The file is committed with the release
   and emptied when the next version starts, so a build of corridor from the repository fetches only its released
   version's builds, and none in between. It sends nothing over the user's link, and needs the remote
   to reach the release's host.
3. **Downloaded by the client, then uploaded:** the client fetches the same file with the system's `curl`, as it
   uses the system's `ssh` (no HTTP or TLS dependency in corridor), checks it against the compiled-in sum, keeps it
   in its cache, `<cache folder>/corridor/bridges/<version>/<target>` (`$XDG_CACHE_HOME` or `~/.cache` on Linux,
   `~/Library/Caches` on macOS, `%LOCALAPPDATA%` on Windows), shared by every app on the machine, and uploads it as
   an embedded build is. A cached build is checked against the sum each time, and fetched again if it doesn't match.
   This is for a remote that can't reach the release's host when the client can.

A build whose sum doesn't match the one the client carries, or that has none, is never uploaded, and a download is
checked on the remote against the client's sum before it is run. The release's builds are checked against the
compiled-in `SHA256SUMS`; the build for the building machine against its own sum,
taken when the client starts, even when the release has a sum for that platform (the release's build has other
bytes): it was compiled into the client in the same build, as the sums are, so it is as trusted as they are. When no source has a build for the platform, the client fails with `UnsupportedPlatform`; when
sources had one and each failed, `InstallFailed`, giving each source's reason; and a client with no builds at all
(the feature off and no other source) fails with `InstallFailed` before asking the remote anything.

### 6.2 Installed: uploaded by the client, or downloaded by the remote

```mermaid
sequenceDiagram
  participant C as Client
  participant R as Remote (ssh)
  C->>R: exec "$HOME/.local/share/corridor/bridge-1.0.0" corridor
  R-->>C: exit 65 (missing)
  C->>R: ssh: uname -sm
  R-->>C: Linux aarch64
  C->>R: ssh: umask 077, mkdir -p, cat > bridge-1.0.0.part   (the binary on stdin)
  C->>R: ssh: check sha256, chmod 700, run --version, mv into place
  C->>R: exec … corridor
  R-->>C: \xFFCORRIDOR/3 + HELLO
```

| | Uploaded by the client (the embedded builds) | Downloaded by the remote |
|---|---|---|
| Remote needs | `sh`, `uname`, `cat`, and `sha256sum` or `shasum` | the same, plus `curl` or `wget`, and access to the release's host |
| Air-gapped or locked-down hosts | works | gives way to the next source |
| What gets checked | the client checks its copy against the sums compiled into it, then the remote checks the sum of what arrived | the remote checks what it fetched against the client's compiled-in sum, never against one a server gives |
| Cost | the binary crosses the user's link once per version (a few MB) | the remote's link |

The download is one more fixed command before the same check: `umask 077`, `mkdir -p` the install folder, and
`curl -fsSL --proto =https --proto-redir =https --connect-timeout 20 -o bridge-<version>.part <address>`, or
`wget -q -T 20 -O … <address>` when there is no `curl`. A fetch that fails leaves no `.part`. It exits 71 when the
remote has neither tool and 72 when the fetch fails (the tool's message kept for the reason); a failed fetch is tried
again (below), and then, like a missing tool or a failed check, gives way to the next source. Its address is fixed in the client, with only corridor's version and the
target's name, from the client's own table, in it. `wget` can't be held to HTTPS on every system (BusyBox's), so the
sum check, not the transport, is what makes the file the release's.

- **The commands are fixed strings in corridor.** Only corridor's own version goes into them, and it must match
  `^[a-z0-9][a-z0-9.-]{0,63}$`. No path or string from the app or the remote side is ever put into a command: the
  endpoint travels in the HELLO, as data (§3.4).
- **`.part`, then a rename**, so a cut upload leaves nothing half-installed. Running it once with `--version` before
  the rename catches a wrong architecture.
- **The check** is one fixed command: the `.part`'s SHA-256 from `sha256sum`, or `shasum -a 256` on macOS, against
  the client's sum, which its copy already matched; then `chmod 700`, `--version` printing exactly corridor's
  version, and `mv`. A `.part` that fails is deleted, and the client fails with `InstallFailed` saying which check:
  the sum (66), the run (67), or no tool to sum with (68).
- **A command that fails before reading its input** (an upload whose folder can't be made) is judged by its exit
  code: the broken pipe the client then writes into is no lost connection, so it fails with `InstallFailed` instead
  of retrying.
- **While installing**, the state is `Installing { from, attempt, sent, total }`: `from` is the source being tried
  (`BuildSource::Embedded`, `BuildSource::DownloadedByRemote`, `BuildSource::DownloadedByClient`), `attempt` its
  try, from 1 to `State::INSTALL_ATTEMPTS` (3), and an upload's progress is updated every 64 KiB; a download on the
  remote, which the client can't follow, and the client's own fetch before its upload, show 0 of 0. Requests the app
  makes wait for the connection, as they do while connecting: no bridge ran, so the first connection's pipelined
  requests were never seen, and they go again. A connection that breaks mid-install is retried after a backoff; a
  bridge still missing right after an install is `InstallFailed`.
- **A download that fails is tried again**, up to 3 times, 1 s and then 2 s apart, each attempt a new `Installing`,
  so the app can show it. Only the fetch is retried (the network, an HTTP error): a missing `curl` or `wget`, or a
  file that doesn't match its sum, gives way to the next source at once, since another try wouldn't change it. The
  client runs the attempts itself, rather than `curl --retry`, so that each reaches the app.
- **The client's fetch** runs `curl -fsSL --proto =https --proto-redir =https --connect-timeout 20 --max-filesize
  67108864 -- <address>` as an argument list, never through a shell, and reads at most 64 MiB of it. It fails, giving
  way to the next source, when there's no `curl`, when the fetch fails 3 times (`curl`'s message kept), or when the
  file doesn't match the sum; a file that doesn't match is neither cached nor uploaded. When every source fails, the
  result is `InstallFailed`, giving each source's reason.
- **The install folder** is `$XDG_DATA_HOME/corridor/` (default `~/.local/share/corridor/`), mode 0700, files
  0700, shared by every app on the machine. On macOS the same path, not `~/Library`: it's a CLI-style tool reached
  over SSH.

### 6.3 Versioned

- **One file per corridor version** (`bridge-<version>`), so apps built with different corridor versions on one
  machine each find their own, and apps built with the same one share it. The bridge deletes all but the 3 most
  recently used at start: each start sets its own file's modified time, and the others are ranked by theirs. It does
  so only when it runs from the install folder, and it leaves `.part` files, other names, folders and links alone.
- **The client starts exactly its own corridor version's bridge.** The HELLO still checks the wire version, and the
  endpoint the app's `NAME` and its version range, so another app's remote side fails with `WrongApp`, one outside
  the range with `VersionMismatch` naming the side to update, and something that isn't corridor with `NotCorridor`
  (§3.1), never with a garbled message.

### 6.4 Started, and stopped

The bridge lives exactly as long as its channel: when the client's input or the endpoint's side ends, it exits. It
opens no port, starts nothing that stays, and never asks for root. Exit codes: 0 when either side ends (after its
HELLO it ends only when the endpoint has closed its side, or once the client's input has ended and the endpoint
followed, so a 0 the client didn't ask for is the app's remote side closing: `LinkLoss::RemoteSideClosed`), 64 for bad
usage, 65 when missing (the start command's own), 69 when the endpoint couldn't be used (after saying why in its
HELLO), 70 for a protocol failure before any HELLO (the reason on stderr, which the client reports).

## 7. Connection states, dropping and reconnecting

### 7.1 States

```mermaid
stateDiagram-v2
  [*] --> Connecting
  Connecting --> Installing: exit 65
  Installing --> Connecting: installed
  Connecting --> WaitingForRemoteSide: the bridge's preamble
  Connecting --> AwaitingApproval: Tailscale check mode
  AwaitingApproval --> WaitingForRemoteSide: approved, the bridge's preamble
  AwaitingApproval --> Failed: not approved
  WaitingForRemoteSide --> Connected: HELLO
  WaitingForRemoteSide --> Reconnecting: nothing at the endpoint, or no answer in 15 s
  WaitingForRemoteSide --> Failed: not corridor, another app, another version
  Connected --> Reconnecting: link lost
  Reconnecting --> Connecting: after a backoff
  Connecting --> Reconnecting: network error
  Connecting --> Failed: host key unknown or changed, auth failed, unsupported platform, install failed
  Connecting --> Offline: the app says stop
  WaitingForRemoteSide --> Offline: the app says stop
  Reconnecting --> Offline: the app says stop, or no network
  Offline --> Connecting: the app says retry, or the network is back
  Failed --> Connecting: the app retries (after the user acted)
```

- `Installing` carries the source of the build being installed and an upload's progress (bytes uploaded), so the app
  can show them.
- `AwaitingApproval` carries the URL to open (§4.4). It never times out on corridor's side: the server decides how
  long it holds the login, and the link's silence deadline doesn't run while it waits (§4.4).
- `WaitingForRemoteSide`: the bridge's preamble came, so the login and the start went through and the bridge runs;
  it is reaching the endpoint for its HELLO. An app shows it as "connected to the machine, waiting for the app on
  it". The bridge waits 15 s for the endpoint's HELLO (well inside the client's 60 s of silence), then answers
  `no_answer` (`LinkLoss::NoAnswer`). `go_offline()` stops the wait, here as in `Connecting`, and the client stays
  `Offline` until `retry()`.
- `Connected` carries the bridge's HELLO (OS, CPU, user, host name, versions).
- `Reconnecting` carries the attempt number, when the next one is, and why the link was lost or the last attempt
  failed (`why`), a `LinkLoss`: which side to look at, typed, so that an app tells the network, the bridge and its
  own remote side apart without reading words; its `Display` is the words to show. It is not an `Error`: nothing is
  for the user to fix, and corridor retries. Its kinds, a closed set like `State` and `Error` (a new one comes with a
  major version, so an app's `match` covers every kind):
  - `Network(words)`: the transport's error ("the server didn't answer in time"), or `ssh`'s own failure (exit 255
    with a line on stderr, its reason).
  - `BridgeSilent`: nothing, not even an answer to a ping, within the keep-alive deadline (§7.2).
  - `BridgeEnded { code, why }`: the bridge exited otherwise: killed (over `ssh`, a signal is 255 with nothing on
    stderr), crashed, or ended before its HELLO; `why` is its last line on stderr, or how it exited.
  - `BridgeMisbehaved(words)`: after its HELLO, a second HELLO, an OPEN, or output that isn't frames.
  - `RemoteSideClosed`: after the HELLO, the bridge exited 0: the endpoint closed its side (§6.4); the app's server
    stopped or restarted.
  - `EndpointUnavailable(words)`: the bridge's `endpoint_unavailable` (§5).
  - `NoAnswer(words)`: the bridge's `no_answer`: the endpoint took the connection and sent no HELLO in 15 s; the
    words say what came of it, if anything.

  Backoff is 1 s, doubling to 60 s, with jitter:
  each wait is a random point in the upper half of its step. The count starts over once a connection gets as far as
  the bridge's HELLO. A network change the OS reports retries at once, as the app's `retry()` does.
- A bridge that ends before its HELLO is a network error, and is retried, unless its exit says otherwise (65,
  missing; 70, a protocol failure, which is `ProtocolViolation`). Before the HELLO, a failed read or write is
  answered the same way: corridor waits for the start command's exit code, as it does when the output closes. A
  start command that exits 65 may close its input before its exit reaches the client, so the client's first write
  can fail first; the bridge is still missing.
- An endpoint the bridge can't reach (`EndpointUnavailable`) is retried like a lost link: the app's remote side may
  start later. Requests waiting for the connection fail with it, as retryable.
- **`Failed` never retries on its own.** Each of its reasons needs the user (confirm a key, fix a key, install a
  build).

### 7.2 What a drop costs

- **Calls in flight** fail with `LinkLost` (retryable). corridor never resends a call itself, because it can't know
  which calls are safe to repeat. The app retries reads, and asks the user about a change whose result it doesn't
  know.
- **Subscriptions** are opened again by corridor after the reconnect. Each stream then yields `Resubscribed`, so the
  app knows it missed events and reloads what it shows: once, when the connection that opened it again has reached
  the bridge (its HELLO, `Connected`), however many attempts failed before; and only for a subscription that ran on
  the connection lost, not one whose first connection never reached the bridge.
- **Detecting a drop:** `ServerAliveInterval` covers the TCP side. A `ping` stream (§5), opened once nothing has come
  from the bridge for 30 s, covers a bridge that hangs: if nothing comes in the 30 s after it, the link is lost.

## 8. Security

**The threat model in one line:** the remote machine is trusted as far as the user's SSH login to it is, and no
further. Its answers are data.

| Rule | How |
|---|---|
| No credentials stored | keys and passphrases stay with `ssh` and the agent (§4.1). With `DirectSsh`, the key and the password are the app's, kept in its platform's secure storage: corridor holds them in memory only while a client that uses them lives, wiped when dropped (`zeroize`), and never writes or logs them. What is wiped: the password, in a `Zeroizing` string, and the copy `russh` makes for each login, which its own `Drop` wipes; the key's private part, whose `ssh-key` types (Ed25519, ECDSA) wipe themselves, as does the copy each login hands `russh`; and `to_openssh`'s text. What isn't corridor's to wipe: a passphrase, and the strings the app passes in, which the app owns. It generates keys as Ed25519, and reads Ed25519 and ECDSA keys, with their passphrase (§4.5) |
| Host keys pinned on first use; a changed key is a hard stop | §4.2 (the `OpenSsh` route); `DirectSsh` the same, in corridor's file in the folder the app gives, with the host key read in the key exchange before any credential is offered, and a fingerprint the app pins in advance accepted only when it matches (§4.5) |
| Direct SSH asks for nothing but its exec channels | no pty, no agent, X11 or port forwarding; `none`, the app's key and the app's password as the only login methods, each only when the server offers it, never keyboard-interactive; the approval URL handed over only when it is `https:`; keep-alives ending a dead session; Ed25519 and ECDSA host keys, no RSA (ADR 0003) (§4.5) |
| The approval URL is only handed over | the first `https:` URL of a line the server sent before the HELLO (its auth banner, or stderr), over either SSH transport; corridor never fetches it, and the app opens it on the user's click; a Tailscale SSH host's key is pinned on first use like any other's (§4.4) |
| No command built from untrusted strings | the install and start commands are fixed; only corridor's version, which matches a strict pattern, goes in (§6.2). The endpoint travels in the HELLO, as data; a command endpoint is run as an argument list, never through a shell, its program and arguments checked against their pattern |
| What's installed is what was released | every build, whatever its source, is checked against the SHA-256 sums the client carries: before it is uploaded and again on the remote, and a download on the remote before it is run: the release's against the compiled-in `SHA256SUMS`, and a repository build's own bridge, compiled into the same client, against its own sum; a build without a sum is never installed; `--version` run before the rename; a `.part` file until then (§6.1, §6.2) |
| The remote, or the client, downloads only corridor's release | from an address fixed in the client, with only corridor's version and a target from the client's table in it; `curl` held to HTTPS, redirects too; only builds whose sums the release compiled in, so a client built from the repository between releases fetches nothing; on the remote, the file checked against the compiled-in sum before it runs, and removed if it fails; on the client, run as an argument list with no shell, at most 64 MiB read, checked before it is cached or uploaded, and a cached file checked again each time it is used (§6.1, §6.2) |
| The bridge reaches only the endpoint the client's protocol names | the endpoint is checked against its pattern by the client and again by the bridge: a Unix socket's path starts with `/` or `~/` and has no empty, `.` or `..` part and nothing but letters, digits, `.`, `_`, `-` and spaces; a TCP endpoint is a port other than 0, which the bridge reaches on `127.0.0.1` or `::1` only, the HELLO carrying no address; a command's program is such a path or a plain name found on `PATH`, with at most 32 arguments of at most 1024 bytes and no control characters; a library's file is such a path (§3.4). The bridge runs no program but the one a command endpoint names, and no code in its own process but the library a library endpoint names, both of which the SSH user could run anyway; it adds no file or network service on the remote |
| A library endpoint is called only through the checked ABI | the bridge calls `corridor_abi_version` first and nothing else unless it is its own version; all its `unsafe` is one module of the `corridor-bridge` program, which copies every buffer and frees it through the library, so no pointer leaves it; the `corridor` crate itself has none. What can't be checked (each function's signature, what the library's initializers do) is the app's library, which runs as the SSH user with no more rights than the user's login (§3.4) |
| The bridge runs as the SSH user, opens no port, stays only as long as its channel | §6.4. It can open only what the SSH user could: the app's socket is as private as the app makes it, and corridor's examples make it the user's alone |
| The bridge treats the endpoint's HELLO as untrusted | it must decode as a HELLO within the frame limits, or the client is told `not_corridor`; after the HELLOs the bridge passes bytes and interprets none |
| The client treats every frame as untrusted | typed decoding, the size and stream limits (§5), errors from a closed set |
| No port forwarding beyond the protocol's own loopback port | a TCP endpoint reaches one loopback port, which is what a local forward does, outside sshd's `AllowTcpForwarding` (a user with a shell could do the same with `nc`). It stays narrow: the port is fixed in the protocol, the bridge reaches it on the loopback address only, and `serve` refuses a listener on any other address. Any other forward is SSH's own `-L`, which `AllowTcpForwarding` still decides |

The crate's README carries these rules as its security section, with the tests that check each (§10).

## 9. Name and repository

**corridor**: a passage between two places, with many doors along it, as one connection carries many streams.
Other names considered: `skybridge` (free on crates.io, but the name of an Apple feature), `tether` and `gangway`
(both taken on crates.io).

**Its own repository from the start**, `solo-swe/corridor`, Apache-2.0, with CI on Linux, macOS and Windows and
`cargo deny`, rather than a crate inside its first user's workspace: it depends on no app by construction, and other
apps take it as a normal dependency. A placeholder 0.0.0 held the name on crates.io until 0.1.0. A release is
published by CI when its tag is pushed (`publish.yml`), through crates.io's trusted publishing: no token is stored,
and the `release` environment can hold it for the maintainer's approval.

**From 1.0, semantic versions.** A change that breaks an app's build or behavior comes with a major version: the
public API, a new variant of `State`, `Error`, `LinkLoss` or any other public enum (none is `#[non_exhaustive]`, so
an app's `match` covers every case and the compiler names what a new version adds), the install's paths and commands,
and the wire or the C ABI (§3.1: their own versions, and a range the two sides agree on). A minor version adds without
breaking: a function, a field of `HostInfo` (the one public struct that is `#[non_exhaustive]`: an app reads it, and
only corridor builds it). corridor's public dependencies, whose types its API carries, are `tokio`, `serde` and
`zeroize`, each at 1.x.

## 10. Tests

- **The public API's auto traits** (`tests/api.rs`): what an app shares between tasks is `Send` and `Sync`, the streams
  are `Send`, the errors are `std::error::Error`; it fails to build when a change would take one away.
- **The wire:** golden vectors, frame limits, flow control (a sender that exceeds its credit is reset), interactive
  before bulk, the preamble behind 64 KiB of noise and past it. All in memory, over duplex pipes.
- **The endpoint's patterns:** paths in and out of the Unix pattern, a TCP port as the HELLO carries it, and 0, out of
  range, a string or an address refused; command lines in and out of the pattern (relative, `..`, shell characters,
  control characters, too many or too long arguments), and the program found on `PATH` in order, under `~/`, or not
  at all. A failed command's error from its last stderr line, typed or `command_failed`. A library's path as the
  HELLO carries it, and one outside the pattern refused.
- **The bridge's relay**, in memory with fake endpoints: a pipelined start, a bytes stream of several windows, an
  endpoint that refuses, closes before its HELLO, speaks garbage or is of another version, one that takes the
  connection and sends nothing, or part of a frame, for 15 s on a paused clock (`no_answer`, saying what came), and
  every bad client HELLO; and as a process, its exit codes, and a TCP endpoint reached on the loopback address (`TCP_NODELAY` set) or
  failing with both loopback addresses named.
- **Versions** (§3.1): the rule for every order of the four numbers, as a table and as a property (both sides decide
  the same, and a mismatch names exactly one side); a `COMPATIBLE` above `VERSION` refused; a HELLO without
  `compatible` read as an exact version. With the client, `serve` and the bridge together: equal versions, an older
  client in the remote side's range and an older remote side in the client's, each side too old (`VersionMismatch`
  naming that side to update, and `serve` closing that connection), another wire at the endpoint
  (`Versions::Corridor`), and each side's view of the other's version in range.
- **The three wrong-endpoint cases** (§3.1), over each endpoint kind that has them: the same app out of range
  (`VersionMismatch`, above); another app's `NAME` at a Unix socket, a TCP port and a library (`WrongApp`, naming the
  endpoint and both names); something that isn't corridor (`NotCorridor`, naming the endpoint): a plain server on the
  TCP port that writes first and one that waits, noise on a Unix socket, a file that isn't a library, a library
  without the ABI's functions and one naming no app; a library of another ABI version (`VersionMismatch` with
  `Versions::Corridor`). And a right app breaking the protocol, an event that doesn't fit its type
  (`ProtocolViolation`). Each error's message names its fix.
- **The library endpoint**, in three layers. An exported handler, driven from plain threads as the C functions drive
  it: each stream kind, a bytes stream past the window as its data is taken, a handler error, a bad request and an
  unknown kind, a cancel while `corridor_next` blocks (the handler's future dropped), a panic (`library_failed`), and
  a protocol whose name breaks the pattern naming no app. A client through the bridge's relay to an exported handler
  over the `InMemory` transport: each stream kind, a reply over 4 MiB, a canceled subscription with the connection
  kept, a library that isn't there (`EndpointUnavailable`), a bridge with no loader, a library of another ABI version
  (`VersionMismatch`, `other_corridor`) or naming no app (`NotCorridor`, `not_corridor`), one of another app
  (`WrongApp`, the client's own check), and each wrong
  item a library may give. And in the bridge program, a real `cdylib` exported with `export!` (`bridge/test-library`,
  built by the tests with a nested `cargo build`), loaded by the program's loader over `InMemory`: each stream kind,
  a handler error and a panic with the connection kept, canceled subscriptions, a build exporting another ABI
  version, a file that isn't a library and a library that isn't there.
- **The remote side's listener:** a TCP listener on a loopback address served; one on any other address (`0.0.0.0`,
  `::`, a LAN address, a link-local one, an IPv4-mapped one) refused.
- **Client, bridge and endpoint together** over the `Local` transport (no SSH), with a test protocol: calls,
  subscriptions, bytes, a handler error, a bridge killed mid-stream (`LinkLost`, then `Resubscribed`; `Reconnecting`
  with `LinkLoss::BridgeEnded`), the endpoint stopped on a live connection (`LinkLoss::RemoteSideClosed`, then
  connected once it is back), a version
  mismatch, an endpoint not listening yet (`EndpointUnavailable`, then connected once it listens), and the same over a
  loopback TCP endpoint (a call, a subscription, a bytes stream, a port nobody listens on yet) and a command endpoint,
  a shell script (each stream kind, a bytes stream of several windows held back by flow control, a failing command,
  output that isn't JSON, a canceled stream sending `SIGTERM` with the connection kept, a command nobody installed).
  The scenario suite
  (`tests/scenarios.rs`) writes these once against the public API, with the limits and the connection states, and
  runs each over every transport's fixture: `Local`, `DirectSsh` with the `direct-ssh` feature, and `SystemSsh` in
  the SSH test job. The test binary is both the
  bridge, through a hook that isn't public, and the endpoint, in a process of its own.
- **Installing**, over `Local` with a temporary home: missing, installed from the embedded builds, checked, a build
  whose sum doesn't match the compiled-in one (or has none) never uploaded, a source without a build for the platform
  or with a failing one giving way to the next, no build anywhere (`UnsupportedPlatform`), a client with no builds at
  all, a wrong checksum on the remote refused, an upload that fails before reading its input (`InstallFailed`, not a
  lost link), a cut upload leaving only a `.part`, and a bridge run from the install folder pruning it to 3 versions.
  The download on the remote, with a fake `curl` or `wget` in a `PATH` of the install's tools alone, so no test
  reaches the network: a good download with `curl`, with `wget` when there's no `curl`, a wrong sum removed, neither
  tool present, a failed fetch leaving no `.part` (each giving way to the next source), and a platform the release
  has no build for fetching nothing; the commands fixed but for the version and the target. The download on the
  client, with a fake `curl`: a build fetched (its arguments checked), cached and uploaded; a cached build uploaded
  without fetching; a cached build that doesn't match fetched again; a fetched build that doesn't match neither
  cached nor uploaded; no `curl`; and all three sources failing, each reason given. On both sides, a fetch that fails
  twice and then works (the third attempt reported in `Installing`), one that fails three times, and a missing tool
  or a wrong sum not tried again. The cache folder on each
  platform. The compiled-in sums parse, every embedded build has one, and both downloads offer exactly the release's
  builds. The scenarios install the build embedded for the
  test machine end to end, through the public API alone.
- **Direct SSH** (§4.5), with no network: an SSH server in the test process (`russh`'s own server half, on a
  loopback port) that runs each exec request through `sh -c` in a home of its own, as `Local` does, so the scenario
  suite runs over a third fixture, `DirectSsh`, end to end with the bridge and the install. And the transport's own
  cases: an unknown host key giving its fingerprint, the key written only for that fingerprint and connecting after
  `trust_host_key`, a changed key a hard stop, a fingerprint pinned in advance accepted when it matches and
  `HostKeyChanged` when it doesn't; `none` accepted (a Tailscale SSH stand-in) with no key or password tried; `none`
  refused and the key accepted; the key refused and the password accepted; a password-only server with no password
  given and a key the server doesn't know (`AuthFailed`, naming the methods); a method the server doesn't offer never
  tried; an approval URL in the auth banner and one on stderr before the HELLO (`AwaitingApproval`, then connected
  once the stand-in lets the login go on), and one with another scheme, refused; the install's
  commands on the same session; a server that stops answering (the keep-alives ending it, `Reconnecting` with
  `LinkLoss::Network`, the connection lost, then a reconnect), and a bridge that dies on a live session
  (`LinkLoss::BridgeEnded`); no pty,
  forwarding or agent asked for; a name's addresses raced (one that never answers costing 250 ms, a refusal moving on
  at once, the first to connect winning, the last failure given when none does). `SshKey`: a generated key read back, its `authorized_keys` line and command, ECDSA keys
  read, an encrypted key read with its passphrase and refused with a wrong one or none, an RSA or malformed key
  refused, and what wipes keys and passwords: the password held in a type that wipes itself and dropped with the
  transport, as the key is, and every kind of key held having a private part that wipes itself when dropped (memory
  isn't read after it is freed, which would take `unsafe`). The address check, as `Target::ssh`'s.
- **Mobile builds:** CI checks that `corridor` with `direct-ssh` builds for `aarch64-linux-android` (the NDK's
  `clang`) and `aarch64-apple-ios` (on macOS). Running on a phone is checked by hand before the release, with a
  small Android app against a Mac (§12): done for 0.2.0 over the LAN (by name and by address, password and key,
  locking the phone, Wi-Fi off and on) and over Tailscale SSH (an approval, and with Remote Login off); what it found
  is in §4.5.
- **Real SSH:** an OpenSSH server in a container (a pinned image, by digest), on Linux CI only. Covered: an unknown
  key gives a fingerprint, a confirmed key connects, a changed key stops, a password-only account fails with
  `AuthFailed`, the install over real `ssh`, a dropped connection (stopping the container) reconnects
  (`tests/ssh.rs`). The container (`tests/sshd/`: Ubuntu 24.04 by digest, its packages from a dated archive snapshot)
  shares the runner's network and process IDs, and a folder holding its user's home, whose name and ID are the
  runner user's: so the scenario suite runs over `SystemSsh` as well, unchanged. Both run only where
  `CORRIDOR_TEST_SSH` names that folder. The same over `DirectSsh`, against OpenSSH's `sshd` (the cases in
  `tests/ssh.rs`, and the scenarios as a transport of their own), so the two SSH implementations are checked against
  each other. macOS and Windows CI run everything but this, with and without `direct-ssh`.
- **The acceptance run:** `cargo make acceptance` runs, in Docker Compose (`tests/compose/`), the real-SSH suites
  above, each test on its own over several rounds, and the acceptance scenarios that run in containers
  (`tests/acceptance.rs`, [acceptance.md](acceptance.md)). The scenarios drive the example apps against a Linux server
  on a network of its own, whose link is cut with `iptables` and slowed with `tc`. It writes a Markdown report. It
  runs by hand, after large changes and before a release, and nothing in it is tied to one machine, so CI could run
  it later. There, the test sshd stops when a file appears (`CORRIDOR_TEST_SSHD_STOP`) rather than through `docker`.
- **A held login:** over a test transport and over `DirectSsh`'s test server, a login held for approval longer than
  the silence deadline (the test's short timing) stays `AwaitingApproval` and connects once let go, rather than being
  given up; and a link silent before its HELLO without an approval is still given up.
- **The approval over the system's `ssh`:** `SystemSsh` asking for an approval for a line with an `https:` URL, the
  first one without its punctuation, and for none with another scheme or none at all (as `DirectSsh`'s case does),
  and Tailscale's banner as `ssh` prints it, from a recorded line. A fake `ssh` (a script) that prints such a line to
  stderr, waits past the silence deadline, then starts the bridge: `AwaitingApproval` with that URL, then connected.
  In the SSH test job, an account of the container's `sshd` (`approver`, the test user again) given a `Banner` with a
  URL and its commands held 2 s (`ForceCommand`): the client passes through `AwaitingApproval` with it, then connects
  with its key, over `SystemSsh` and `DirectSsh` alike.
- **On a real tailnet, by hand:** the phone run before 0.2.0 covered Direct SSH to a Tailscale SSH host, with an
  approval (§4.5). The system's `ssh` to one needs a desktop client and another machine as the host (a Mac reaches
  only its own `sshd` at its own tailnet address, not Tailscale SSH); it is checked when such a pair is at hand, and
  the container's banner case stands in for it in CI.
- **By hand, on real devices:** [acceptance.md](acceptance.md) lists the scenarios tried on real computers and phones,
  over real networks, SSH servers and a tailnet, with the example apps.

## 11. Decisions

1. **SSH:** the system's `ssh` first (§4); then `DirectSsh`, an SSH client in the app's process (`russh`), for
   mobile clients (§4.5, ADR 0003).
2. **Installing:** uploaded by the client from its embedded builds first, then downloaded by the remote, then
   downloaded by the client and uploaded (§6.1, §6.2).
3. **Name and repository:** `corridor`, in its own repository (§9).
4. **Password and 2FA hosts:** out of the first version: keys and the agent only (§4.1).
5. **Windows remotes:** out of the first version (§3.4). Windows as the local machine works.
6. **The test sshd:** a container in Linux CI (§10).
7. **Tailscale:** no route of its own. A Tailscale SSH machine is reached at its MagicDNS name by `Target::ssh` or
   `Target::direct`, logging in with `none`, its host key pinned on first use, and check mode handed to the app as
   `AwaitingApproval` over either transport (§4.4). A route over the `tailscale` CLI (a machine list, the tailnet's
   host keys, userspace networking, a target choosing its route) was designed and left out as convenience (CR-48).
8. **Direct SSH's dependency:** `russh` with `ring` and without RSA, behind the feature `direct-ssh`, off by default;
   `cargo deny` checks the targets corridor builds for (ADR 0003).
9. **Direct SSH's login:** the user gives a host, a user and a port; corridor tries `none` (Tailscale SSH), then the
   app's key, then the app's password. The app holds the secrets and hands them in, and corridor keeps them only in
   memory, wiped when dropped. Unlike `SystemSsh` (decision 4), a password is taken: on a phone the app, not a
   terminal, asks for it. A `Signer` over a key that never leaves the platform's keystore comes later (§4.5).

## 12. Implementation tasks

Tracked in this repository's task list (atm, `.agentic-task-manager/`), as `COR-` tasks:

1. **The repository:** Cargo project, license, README, CI on three platforms, `cargo deny`.
2. **The wire:** framing, HELLO, streams, flow control, limits, golden vectors; the `Local` transport.
3. **The bridge half:** `run`, the `Handle` trait, preamble and stdout handling, exit codes, pruning versions.
4. **The client half:** `Client`, calls, subscriptions, bytes, the connection states, reconnecting, `Resubscribed`.
5. **`SystemSsh` and the `Route` trait, with `OpenSsh`:** the `ssh` command, `BatchMode`, keep-alives, error
   mapping (auth, unknown and changed keys), the known-hosts file and fingerprint flow.
6. **Tailscale** (§4.4): planned as a route of its own, then left out (CR-48); what it needed is items 18 and 19.
7. **Installing:** platform detection, upload, checksums, `.part` and rename; the embedded builds and the
   compiled-in sums, then the downloads (ADR 0002).
8. **The SSH test job:** the container and the real-SSH tests in Linux CI. CI work, so its own task.
9. **The README's security section** (§8) with the test behind each rule, and 0.1.0 published.

Direct SSH (§4.5), for 0.2.0, in the sprint Mobile Transport:

10. **The dependency and the key:** `russh` behind `direct-ssh`, `deny.toml`'s targets, and `SshKey` (generate, read,
    `to_openssh`, `public_line`, wiped on drop), with its tests.
11. **The test server:** `russh`'s server half in the test process, running exec requests through `sh -c` in its own
    home, with switches for each case §10 lists (host keys, methods, banner, silence).
12. **`DirectSsh` and `Target::direct`:** the session, exec channels, keep-alives, the login methods (`none`, the
    key, the password), the error
    mapping, the known-hosts file and `trust_host_key`, `host_key(fingerprint)`, the auth banner and
    `AwaitingApproval`; the transport's tests against the test server.
13. **The scenarios over `DirectSsh`:** the third fixture in `tests/scenarios.rs`, with the install.
14. **CI:** the mobile build checks, and the real-SSH job over `DirectSsh` too.
15. **The example:** the chat client's direct target, and its README.
16. **The Android example:** the chat client as a small Android app (no Tauri), `examples/chat-android/`, for the
    check on a phone.
17. **On a phone, by hand:** the Android example reaching a Mac over the LAN and over Tailscale, before 0.2.0; and
    the README's status and security tables, the CHANGELOG, and 0.2.0 released.

Tailscale SSH (§4.4), for 0.3.0, in the sprint Tailscale Route:

18. **A held login isn't silence:** the link's silence deadline paused in `AwaitingApproval`, over every transport,
    with its tests (§10).
19. **The approval over the system's `ssh`:** `SystemSsh` answering `approval_url` as `DirectSsh` does (one shared
    function); the unused `Error::TailscaleUnavailable` and `Target::tailscale`'s mentions removed; the fake-`ssh` and
    the container's `Banner` tests (§10); the README (status, routes, security table), the crate's description where
    it names "Tailscale routes" (`src/lib.rs`, `AGENTS.md`), and the CHANGELOG, and 0.3.0 released.
