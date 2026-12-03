# corridor

A Rust library for an app to reach its remote side over SSH.

The app declares the messages it exchanges with its remote side, and corridor takes care of the rest:

- **connecting over SSH**, with the user's own SSH setup, or over **Tailscale**, where the tailnet already knows the
  machines and approves the login;
- **a small bridge** on the remote machine, built by the app from corridor's bridge half, which corridor installs,
  keeps at the right version and starts. It's a program on the connection's standard input and output (no port, no
  socket, no daemon) that hands each request to the app's own remote side, which corridor never touches;
- **one connection per machine** carrying many streams (calls, subscriptions, bytes), with flow control;
- **a dropped connection**: corridor notices, backs off, reconnects, and tells the app what was lost.

> [!NOTE]
> **Status:** 0.0.0 is a placeholder that holds the name. The design is in [docs/design.md](docs/design.md); 0.1.0
> brings the library.

## Examples

Small apps in [examples/](examples/), each runnable on one machine with `--local`:

- [chat](examples/chat/): one binary as the client, the bridge and the person on the remote side. A message goes out
  as a call and comes back with an ACK, and the client subscribes to the other side's messages.
- [fetch](examples/fetch/): lists a remote folder and downloads a remote file as a bytes stream, with flow control,
  the install's progress, and the app's own rules for paths.

## License

Apache-2.0, see [LICENSE](LICENSE).
