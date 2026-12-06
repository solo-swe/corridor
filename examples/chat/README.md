# chat

A small chat over corridor, for an imaginary chat app. It shows a call, a subscription, and the app's remote side
serving its protocol with `corridor::remote::serve` on a **Unix socket**: the endpoint for a daemon that keeps
running. The same chat comes with each other endpoint kind, sharing this folder's client and messages:

| Example | Endpoint | Fits | The remote side |
|---|---|---|---|
| `chat` (this one) | `Endpoint::unix` | a daemon that keeps running | `chat serve`, listening on a Unix socket |
| [chat-tcp](../chat-tcp/) | `Endpoint::tcp` | a daemon that already listens on a port, or one in another language | `chat-tcp serve`, listening on `127.0.0.1` |
| [chat-cli](../chat-cli/) | `Endpoint::command` | wrapping an existing tool | a CLI the bridge runs once per stream |
| [chat-lib](../chat-lib/) | `Endpoint::library` | an app whose state lives in files or a database its library reads | a shared library the bridge loads |

And one with another route: **`chat-direct`** reaches this chat's `chat serve` with corridor's own SSH client
(`Target::direct`, the `direct-ssh` feature) instead of the system's `ssh`, as an app on a phone does. See
[With corridor's own SSH client](#with-corridors-own-ssh-client) below. [chat-android](../chat-android/) is the same
client as an Android app.

One binary plays both parts:

| Command | Part |
|---|---|
| `chat --local`, or `chat <ssh destination>` | the client, on your machine |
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

In one terminal, the remote's person:

```sh
cargo run --example chat -- serve --local
```

In another, the client:

```sh
cargo run --example chat -- --local
```

`--local` puts the remote's home in your temporary folder and uses no SSH (`--home DIR` on both sides puts it in
`DIR` instead). On the first run corridor installs its
bridge there, and you see the install's progress.

## Over SSH

Build the chat for the server (`cargo build --release --example chat`, with `--target …` for another platform), copy
it there, and run `chat serve` in a terminal of its own. Then, on your machine:

```sh
cargo run --example chat -- you@build-box
```

corridor installs its bridge on the first connect. A released corridor carries builds for Linux on x86-64 and arm64;
a build from this repository carries one for the machine it was built on, so it installs on servers of the same
platform. The host must already be in your `known_hosts` (connect once with `ssh` to check its key).

## With corridor's own SSH client

`chat-direct` connects without the system's `ssh`, as an app on a phone does, and walks through what such an app
shows the user the first time. The quickest way to try it is a Mac against its own Remote Login (System Settings,
General, Sharing, Remote Login on):

```sh
cargo run --example chat -- serve
```

in one terminal, and in another:

```sh
cargo run --example chat-direct --features direct-ssh -- localhost "$USER"
```

(`--port N` for another SSH port, `--folder DIR` for the client's own folder.)

1. **Its key.** On its first run it makes an Ed25519 key and keeps it in `~/.local/share/chat-direct/key`, mode
   0600: an app would keep it in the platform's keystore. It prints the command that adds the key on the host; run
   it there once (in another terminal, for this Mac) and later runs log in with the key alone.
2. **The host's key.** corridor keeps its own known-hosts file, in the same folder, apart from `~/.ssh/known_hosts`.
   The first time, the client shows the host's fingerprint; compare it with what the host prints
   (`ssh-keyscan -t ed25519 localhost | ssh-keygen -lf -`, run on the host: it asks the host's own `sshd`, wherever
   the system keeps its keys) and type `yes`. A key that changes later stops the
   client.
3. **A password,** when the host doesn't take the key yet: the user's own login password on a Mac. It is read with
   the terminal's echo off and kept in memory only.

Then it chats as `chat` does. corridor installs its bridge on the first connect: a build of corridor from this
repository carries one for the machine it was built on, so on a Mac against itself it installs at once.

Over Tailscale, give the host's MagicDNS name or tailnet address. A host running Tailscale SSH lets the client in
with no key or password, and a check-mode rule shows `-- approve the login at https://…` until the user approves in
a browser.
