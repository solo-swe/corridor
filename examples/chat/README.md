# chat

A small chat over corridor, for an imaginary chat app. It shows a call, a subscription and a bridge that relays to
the app's own program on the remote. One binary plays every part:

| Command | Part |
|---|---|
| `chat --local`, or `chat <ssh destination> [bridges folder]` | the client, on your machine |
| `chat corridor` | the bridge, which corridor installs and starts on the remote |
| `chat serve [--local]` | the person on the remote machine, in a terminal of their own |

- **A message you type** goes out as a call, `Send(text)`. The bridge relays it to `chat serve`, which prints it and
  answers. You see the ACK: `✓ (3 ms)`, with the round trip's time.
- **The client subscribes** to the other side's messages: what the person types in `chat serve` shows up as
  `them: …`.
- **The connection's state** shows on lines starting `--`: connecting, the install's progress, connected,
  reconnecting, offline. After a dropped link, `(reconnected; messages may have been missed)` says the subscription
  was opened again.
- **When no one runs `chat serve`**, the bridge answers with a retryable error, "no one is on the other side". The
  client keeps subscribing every 2 seconds, so the chat starts once `chat serve` does.

`chat serve` listens on `~/.local/share/chat/chat.sock`, in a folder only its user can open (mode 0700, the socket
0600). The bridge runs as the same user, connects to it, and speaks lines: `SEND <text>` is answered with `ACK`, and
`LISTEN` with each message typed.

Type `/offline` to disconnect, `/retry` to connect again, and Ctrl-D to quit.

## Both sides on one machine

In one terminal, the remote's person:

```sh
cargo run --example chat -- serve --local
```

In another, the client:

```sh
cargo run --example chat -- --local
```

`--local` puts the remote's home in your temporary folder and uses no SSH. The client installs the running binary
as the bridge each time, so you see the install's progress.

## Over SSH

The bridge must be built for the remote's platform, and named for it in a folder: corridor picks the build by the
remote's `uname -sm` (see `Bridge::bundled`). For a Linux server on x86-64, with the musl target installed
(`rustup target add x86_64-unknown-linux-musl`):

```sh
cargo build --release --example chat --target x86_64-unknown-linux-musl
mkdir -p target/chat-bridges
cp target/x86_64-unknown-linux-musl/release/examples/chat target/chat-bridges/x86_64-unknown-linux-musl
```

Copy the same build to the server and run `chat serve` there, in a terminal of its own. Then, on your machine:

```sh
cargo run --example chat -- you@build-box
```

corridor installs the bridge on the first connect, in `~/.local/share/chat/corridor/`. The host must already be in
your `known_hosts` (connect once with `ssh` to check its key).
