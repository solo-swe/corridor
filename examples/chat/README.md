# chat

A small chat over corridor, for an imaginary chat app. It shows a call, a subscription, and the app's remote side
serving its protocol with `corridor::remote::serve`. One binary plays both parts:

| Command | Part |
|---|---|
| `chat --local`, or `chat <ssh destination> [bridges folder]` | the client, on your machine |
| `chat serve [--local]` | the chat's remote side, run by the person on the remote machine in a terminal of their own |

Between them runs corridor's bridge, which corridor installs and starts on the remote: it reaches the chat's
endpoint, the Unix socket `~/.local/share/chat/chat.sock` that `chat serve` listens on, and passes the bytes through.

- **A message you type** goes out as a call, `Send(text)`. `chat serve` prints it and answers. You see the ACK:
  `✓ (3 ms)`, with the round trip's time.
- **The client subscribes** to the other side's messages: what the person types in `chat serve` shows up as
  `them: …`.
- **The connection's state** shows on lines starting `--`: connecting, the install's progress, connected,
  reconnecting, offline. After a dropped link, `(reconnected; messages may have been missed)` says the subscription
  was opened again.
- **When no one runs `chat serve`**, the bridge finds nothing at the endpoint, and the client is told so: messages
  fail with "the app's remote side isn't available", and corridor keeps reconnecting, so the chat starts once
  `chat serve` does.

`chat serve` makes the socket's folder its user's alone (mode 0700, the socket 0600). The bridge runs as the same
user, over the same user's SSH login.

Type `/offline` to disconnect, `/retry` to connect again, and Ctrl-D to quit.

## Both sides on one machine

Build corridor's bridge first; the client installs it from the workspace's build:

```sh
cargo build -p corridor-bridge
```

In one terminal, the remote's person:

```sh
cargo run --example chat -- serve --local
```

In another, the client:

```sh
cargo run --example chat -- --local
```

`--local` puts the remote's home in your temporary folder and uses no SSH. The client installs the bridge afresh
each time, so you see the install's progress.

## Over SSH

The bridge must be built for the remote's platform, and named for it in a folder: corridor picks the build by the
remote's `uname -sm` (see `Bridge::bundled`). For a Linux server on x86-64, with the musl target installed
(`rustup target add x86_64-unknown-linux-musl`):

```sh
cargo build --release -p corridor-bridge --target x86_64-unknown-linux-musl
mkdir -p target/chat-bridges
cp target/x86_64-unknown-linux-musl/release/corridor-bridge target/chat-bridges/x86_64-unknown-linux-musl
```

Build the chat for the server the same way (`cargo build --release --example chat --target …`), copy it there, and
run `chat serve` in a terminal of its own. Then, on your machine:

```sh
cargo run --example chat -- you@build-box
```

corridor installs the bridge on the first connect, in `~/.local/share/corridor/`. The host must already be in your
`known_hosts` (connect once with `ssh` to check its key).
