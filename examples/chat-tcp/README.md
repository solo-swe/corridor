# chat-tcp

The [chat](../chat/), its remote side listening on a **TCP port** on the remote's loopback address, `127.0.0.1:47341`
(`Endpoint::tcp(47341)`). The client, the messages and the remote side are `chat`'s; only the endpoint differs.

**When to pick it:** your app's remote side is a daemon that already listens on a port, or one written in another
language that speaks corridor's wire over TCP. A Rust daemon that you write for corridor is better served by a Unix
socket ([chat](../chat/)), whose file permissions keep other users of the machine out.

The bridge reaches the port on the loopback address only: the protocol names the port, never an address, so a chat
can't be pointed at another machine. Any user of the remote machine can connect to a loopback port, so an app whose
remote side holds anything private checks who connects, or uses a Unix socket instead.

| Command | Part |
|---|---|
| `chat-tcp --local`, or `chat-tcp <ssh destination>` | the client, on your machine |
| `chat-tcp serve` | the chat's remote side, run by the person on the remote machine in a terminal of their own |

## Both sides on one machine

In one terminal, the remote's person:

```sh
cargo run --example chat-tcp -- serve
```

In another, the client:

```sh
cargo run --example chat-tcp -- --local
```

`--local` puts the remote's home (where corridor installs its bridge) in your temporary folder and uses no SSH; the
port is this machine's.

## Over SSH

Build `chat-tcp` for the server (`cargo build --release --example chat-tcp`), copy it there, and run `chat-tcp serve`
in a terminal of its own. Then, on your machine:

```sh
cargo run --example chat-tcp -- you@build-box
```

The remote person runs only `chat-tcp serve`; corridor installs its bridge on the first connect, as for
[chat](../chat/).
