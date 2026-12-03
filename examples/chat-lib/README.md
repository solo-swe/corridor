# chat-lib

The [chat](../chat/), its remote side a **shared library** that the bridge loads
(`Endpoint::library("~/.local/lib/libchat.so")`). The client and the messages are `chat`'s; the library is the crate
in [chat-library](../chat-library/), exported with `corridor::remote::export!`.

**When to pick it:** your app's state lives in files or a database that a library can read, and you want no daemon
on the remote. The bridge loads the library once per connection and calls it for each stream, in its own process; the
handler is written as for `corridor::remote::serve`, and `export!` turns it into corridor's C ABI
([docs/corridor.h](../../docs/corridor.h)). The library runs as the SSH user, with what that user can already do: the
bridge runs no code but the library the endpoint names.

The library's handler keeps the messages in files, as [chat-cli](../chat-cli/) does:

- **A call** appends the message to `~/.local/share/chat/inbox`; its reply is the ACK.
- **A subscription** follows `~/.local/share/chat/outbox` and sends each new line as an event, until the client
  unsubscribes or leaves.

The person on the remote chats through those files with **`chat-lib say`**: it prints what lands in the inbox and
appends what they type to the outbox.

So unlike [chat](../chat/) and [chat-tcp](../chat-tcp/), the client connects with no one on the remote: the
endpoint is the library, which the bridge loads on each connection, and `say` is only the person reading the files.
A message sent while no `say` runs still gets its ACK and waits in the inbox, but `say` shows only what arrives
after it starts.

| Command | Part |
|---|---|
| `chat-lib --local`, or `chat-lib <ssh destination>` | the client, on your machine |
| `chat-lib say [--local]` | the person on the remote machine, in a terminal of their own |
| `libcorridor_example_chat_library.so` (`.dylib` on macOS), installed as `~/.local/lib/libchat.so` | the chat's remote side, loaded by corridor's bridge |

## Both sides on one machine

Build the library first (plain `cargo build` at the repository's root builds it too):

```sh
cargo build -p corridor-example-chat-library
```

In one terminal, the remote's person:

```sh
cargo run --example chat-lib -- say --local
```

In another, the client:

```sh
cargo run --example chat-lib -- --local
```

`--local` puts the remote's home in your temporary folder and uses no SSH (`--home DIR` on both sides puts it in `DIR`
instead). The client copies the library built beside it to the home's `.local/lib/libchat.so`, where the endpoint
names it, as the person on a real remote installs it by hand; `--library FILE` copies another build instead.

## Over SSH

Build the library for the server (`cargo build --release -p corridor-example-chat-library`, with `--target …` for
another platform) and copy it to `~/.local/lib/libchat.so` there, keeping the name the endpoint gives it whatever the
platform's own suffix. Copy `chat-lib` too, for `chat-lib say`. Then, on your machine:

```sh
cargo run --example chat-lib -- you@build-box
```

corridor installs its bridge on the first connect, as for [chat](../chat/); the remote person installs only the
library. The bridge refuses a library of another ABI version than its own (`corridor_abi_version`), and the client
one of another chat `NAME` or `VERSION`.
