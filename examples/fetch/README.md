# fetch

A remote file fetcher over corridor, for an imaginary fetch app. It shows what the [chat](../chat/) example doesn't:
a bytes stream with flow control, the install's progress, and what a dropped link does to a download.

| Command | What it does |
|---|---|
| `fetch <remote> ls [folder]` | a call: the folder's entries, with sizes; folders end in `/` |
| `fetch <remote> get <path> [local path]` | a bytes stream: the file, written to disk as it comes, with a progress line |
| `fetch serve` | the fetcher's remote side, left running on the remote machine |

`<remote>` is `--local` or an SSH destination. Paths are relative to the remote user's home. Between the client
and `fetch serve` runs corridor's bridge, which corridor installs and starts on the remote: it reaches the fetcher's
endpoint, the Unix socket `~/.local/share/fetch/fetch.sock` that `fetch serve` listens on.

- **Flow control:** the client writes each piece to disk before reading the next. While it writes, it gives no
  credit back, so a slow disk holds the remote's reading back, and memory stays flat on both sides.
- **The app's own rule for paths**, in its handler: only under the remote user's home, with no `..` and no link out
  of it. A refused path comes back as the handler's error:
  `refused: "../../etc/hosts" leads out of your home`.
- **The install shows:** on a first connect, corridor uploads the bridge, and the client shows its progress.
- **A dropped link** fails the download with `LinkLost`. corridor never resends on its own, so the example says so,
  removes its `.part` file, and asks you to run `get` again.

## On one machine

```sh
cargo build -p corridor-bridge
cargo run --example fetch -- --local ls
cargo run --example fetch -- --local ls photos
cargo run --example fetch -- --local get photos/sunset.raw
```

`--local` puts the remote's home in your temporary folder, with a few files in it (`notes.txt`, and a 24 MiB
`photos/sunset.raw`), and uses no SSH. The client serves the remote side itself, as `fetch serve` would, and
installs the workspace's build of the bridge afresh each run, so you see the install.

## Over SSH

Build corridor's bridge for the remote's platform into a folder, named for its Rust target, as the
[chat example](../chat/README.md#over-ssh) shows, here into `target/fetch-bridges` (or a folder named by
`FETCH_BRIDGES`). Build the fetcher for the server too, copy it there and leave `fetch serve` running. Then:

```sh
cargo run --example fetch -- you@build-box ls
cargo run --example fetch -- you@build-box get logs/today.log
```
