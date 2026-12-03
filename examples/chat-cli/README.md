# chat-cli

The [chat](../chat/), its remote side a **command** that the bridge runs once per stream
(`Endpoint::command(&["~/.local/bin/chat-cli", "endpoint"])`). The client and the messages are `chat`'s.

**When to pick it:** you are wrapping an existing tool, or your app's remote side is a CLI anyway. Nothing keeps
running on the remote between streams, and the command can be written in any language: it reads the request as JSON
on its standard input and writes the answer on its standard output.

For each stream, the bridge runs `~/.local/bin/chat-cli endpoint <kind>`, as an argument list and never through a
shell:

- **A call**, `endpoint call`: reads `{"Send": "…"}`, appends the message to `~/.local/share/chat/inbox`, and prints
  the reply, `null`, the ACK.
- **A subscription**, `endpoint subscribe`: follows `~/.local/share/chat/outbox` and prints each new line as a JSON
  string, one event a line, until the bridge stops it (`SIGTERM`) when the client unsubscribes or leaves.
- **A failure** is a JSON error, `{"code", "message", "retryable"}`, on the last line of its standard error, with an
  exit other than 0; the client gets it as a `RemoteError`.

Since the command keeps no process running, the person on the remote chats through those files with **`chat-cli
say`**: it prints what lands in the inbox and appends what they type to the outbox.

So unlike [chat](../chat/) and [chat-tcp](../chat-tcp/), the client connects with no one on the remote: the
endpoint is the command, which the bridge runs whenever a stream asks, and `say` is only the person reading the
files. A message sent while no `say` runs still gets its ACK and waits in the inbox, but `say` shows only what
arrives after it starts.

| Command | Part |
|---|---|
| `chat-cli --local`, or `chat-cli <ssh destination>` | the client, on your machine |
| `chat-cli say [--local]` | the person on the remote machine, in a terminal of their own |
| `chat-cli endpoint <call \| subscribe>` | the command, run by corridor's bridge (hidden from `--help`) |

## Both sides on one machine

In one terminal, the remote's person:

```sh
cargo run --example chat-cli -- say --local
```

In another, the client:

```sh
cargo run --example chat-cli -- --local
```

`--local` puts the remote's home in your temporary folder and uses no SSH (`--home DIR` on both sides puts it in `DIR`
instead). The client copies its own binary to the home's `.local/bin/chat-cli`, where the endpoint names it, as the
person on a real remote installs it by hand.

## Over SSH

Build `chat-cli` for the server (`cargo build --release --example chat-cli`) and copy it to `~/.local/bin/chat-cli`
there. The remote person runs `chat-cli say` in a terminal of their own. Then, on your machine:

```sh
cargo run --example chat-cli -- you@build-box
```

corridor installs its bridge on the first connect, as for [chat](../chat/); the remote person installs only the
command.
