# corridor

A Rust library for an app to reach its remote side over SSH.

The app declares the messages it exchanges with its remote side, and the endpoint where that side listens (a Unix
socket, a TCP port on the loopback address, or a command run once per stream), and corridor takes care of the rest:

- **connecting over SSH**, with the user's own SSH setup, or over **Tailscale**, where the tailnet already knows the
  machines and approves the login;
- **its own bridge** on the remote machine, which corridor installs, keeps at its version and starts, and which the
  app never sees. It runs on the connection's standard input and output (no port, no daemon) and carries the
  streams to the app's endpoint, which a Rust app serves with `corridor::remote::serve`;
- **one connection per machine** carrying many streams (calls, subscriptions, bytes), with flow control;
- **a dropped connection**: corridor notices, backs off, reconnects, and tells the app what was lost.

> [!NOTE]
> **Status:** 0.0.0 is a placeholder that holds the name. The design is in [docs/design.md](docs/design.md); 0.1.0
> brings the library.

## Examples

Small apps in [examples/](examples/), each runnable on one machine with `--local`:

- [chat](examples/chat/): one binary as the client and the person on the remote side. A message goes out
  as a call and comes back with an ACK, and the client subscribes to the other side's messages. Its remote side
  listens on a Unix socket; the same chat comes with each other endpoint kind, to compare them side by side:
  [chat-tcp](examples/chat-tcp/) (a loopback TCP port), [chat-cli](examples/chat-cli/) (a command run once per
  stream) and [chat-lib](examples/chat-lib/) (a shared library the bridge loads).
- [fetch](examples/fetch/): lists a remote folder and downloads a remote file as a bytes stream, with flow control,
  the install's progress, and the app's own rules for paths.

## License

Apache-2.0, see [LICENSE](LICENSE).
