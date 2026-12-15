# corridor: acceptance tests, by hand

What we try on real computers and phones before calling a release good: real networks, real SSH servers, a real
tailnet, with the example apps in [`examples/`](../examples/). It adds to what `cargo test` and CI's container
`sshd` already check (the design's [§10](design.md#10-tests)), and repeats none of it: the wire, the limits, the
endpoint patterns, the install's failure cases and the library ABI's cases stay there.

**Status:** approved (COR-59). The test is COR-64, and each fix a run turns up becomes a task of its own.
[§10](#10-what-the-examples-cant-show-yet) lists what the examples can't show yet.

**In containers:** `cargo make acceptance` ([tests/compose](../tests/compose/README.md)) runs 2.1, 2.7, 2.8, 3.1,
3.2, 6.1, 6.2, 7.1 to 7.3, 8.3, 8.4, 9.1, 9.3 and 9.4 against a Linux server in Docker, with its report in
`target/acceptance/`. The rest need real devices and networks, and are run by hand.

## 1. How to read a scenario

Each scenario gives its **devices**, its **setup**, numbered **steps** (what to do, then what to see after `→`), what
counts as a **pass**, and what to **note** when it doesn't. Its priority is in its title:

| | Means |
|---|---|
| **must** | run before a release is called accepted |
| **should** | run when the devices are at hand; a release can go without it, saying so |
| **could** | worth one run, not one per release |

Lines the examples print are quoted as they print them: the chat clients show the connection's state on lines
starting `--`, an ACK as `✓ (12 ms)`, a failed message as `✗ …`, the other side's messages as `them: …`.

### 1.1 The devices

Scenarios name devices by role. One machine can play several roles, but never both ends of one scenario unless it
says so.

| Role | What it is | Needs |
|---|---|---|
| **L** | a Linux desktop or laptop (x86-64), with this repository and Rust | `ssh`, an agent with a key |
| **M** | a Mac (Apple silicon), with this repository and Rust | Remote Login on, for the scenarios where it is the remote |
| **S** | a Linux server that isn't on the desk: a cloud VM or a machine in another room, reached over the internet or the LAN | `sshd` with key login; root, for the scenarios that say so |
| **A** | a small arm64 Linux machine (a Raspberry Pi, an arm64 VM) | `sshd` |
| **T** | a Tailscale SSH host: a Linux machine on the tailnet with Tailscale SSH on (`tailscale set --ssh`); S can play it | rights to edit the tailnet's SSH policy |
| **P** | an Android phone with [chat-android](../examples/chat-android/) installed, on Wi-Fi and on cellular | the Tailscale app, for the tailnet scenarios; USB debugging, for its log |

Networks: the **LAN** (home Wi-Fi), **cellular** (the phone's own, and its hotspot as a slow link for a laptop), and
the **tailnet**.

### 1.2 Before any run

- **The version under test.** Note the commit (`git rev-parse --short HEAD`) and corridor's version. A scenario run
  from this repository tests that commit; [2.5](#25-an-app-built-against-the-published-crate-must) tests what
  crates.io serves.
- **The remote side's binary.** A remote of the client's own OS and CPU takes a copy of the client's build
  (`cargo build --release --example chat`, then `scp`); any other is built there, from a checkout of the same commit.
- **A fresh remote** has no install folder: on the remote, `rm -rf ~/.local/share/corridor`.
- **A fresh client** has no pinned host key: for `chat-direct`, delete `~/.local/share/chat-direct/corridor/known_hosts`
  (or give a new `--folder`); for `chat-android`, clear the app's storage.
- **Keep the output.** Run each client under `script` (`script -q run.txt cargo run …`), so the whole terminal is
  kept with its timing.

### 1.3 What to note when a scenario doesn't pass

Always: the scenario, the date, the devices and their OS versions, the commit, and the client's whole output. Then,
as the scenario says, any of:

| What | How |
|---|---|
| What `ssh` itself does with the same target | `ssh -v <target> true`, and `ssh -V` on both machines |
| What is installed on the remote | `ls -la ~/.local/share/corridor` |
| Which bridges run on the remote | `pgrep -fl 'corridor/bridge-'` |
| The phone's log | `adb logcat -s corridorchat`, with the phone on USB |
| Timings | wall-clock times of each step, to the second: when the network went, when the state changed, when it came back |
| The tailnet's side | `tailscale version` and `tailscale status` on both machines; the SSH rule that applied |

A run's result goes in its task: pass, or what was seen instead, with the notes above.

## 2. The first connection, over the system's `ssh`

### 2.1 A fresh Linux server (must)

**Devices:** L as the client, S as the remote (the same OS and CPU as L), over the internet or the LAN.
**Setup:** S is fresh (§1.2); S is in L's `known_hosts` (`ssh you@S true` works with no question); `chat` is copied
to S but **not started**.

1. On L: `cargo run --example chat -- you@S` → `-- connecting`, then `-- installing the bridge: 0%` up to `100%`, then
   `-- not connected (the app's remote side isn't available: …); reconnecting (attempt 1)`, the attempts going on.
2. Type `hello` → `✗ the app's remote side isn't available: …`.
3. On S, in a terminal of its own: `chat serve` → within the next attempt (a minute at most; `/retry` on L makes it
   at once), L shows `-- connected to you@<S's host name> (linux x86_64, bridge <version>)`.
4. Type `hello` on L → `✓ (… ms)` on L, the message in `chat serve`'s terminal.
5. Type `hi back` in `chat serve` → `them: hi back` on L.
6. On S: `ls -la ~/.local/share/corridor` → the folder is mode 0700 and holds one file, `bridge-<version>`, mode
   0700, and no `.part`. `pgrep -fl 'corridor/bridge-'` → one bridge.
7. Ctrl-D on L → the client ends. On S, `pgrep -fl 'corridor/bridge-'` → none, within a second or two.
8. Run step 1 again → `-- connecting`, then `-- connected …`, with no install line.

**Pass:** every line as above; the second connect installs nothing; no bridge outlives its client; `ss -ltnp` on S
shows no port corridor opened.
**Note:** the round trip of the first ACKs; how long the install took; §1.3's `ssh -v` and the install folder if the
install fails.

### 2.2 A Mac as the remote: the remote downloads its bridge (must)

**Devices:** L as the client, M as the remote, on the LAN. A build of corridor on L carries no Mac bridge, so the
Mac fetches its own from corridor's release.
**Setup:** M is fresh, with Remote Login on and in L's `known_hosts`; `chat serve` runs on M (built there).

1. On L: `cargo run --example chat -- you@M` → `-- connecting`,
   `-- the remote is downloading the bridge (attempt 1 of 3)`, then `-- connected to you@… (macos aarch64, bridge
   <version>)`.
2. Chat both ways, as 2.1's steps 4 and 5.
3. On M: `ls -la ~/.local/share/corridor` → `bridge-<version>`, mode 0700; `codesign -dv` on it → signed.

**Pass:** connected after one download attempt; the bridge runs on macOS with no Gatekeeper dialog on M.
**Note:** how long the download took; whether macOS showed any dialog; `shasum -a 256` of the installed file against
`src/client/install/SHA256SUMS`.

Only for a commit whose `SHA256SUMS` holds the release's sums: a commit between releases downloads nothing, and
fails (`-- failed: …`, naming the platform or the install), which is right.

### 2.3 A remote that can't reach the release: the client downloads, then uploads (should)

**Devices:** L as the client, M (or A) as the remote. **Setup:** as 2.2, and on the remote, as root, a line
`127.0.0.1 github.com` in `/etc/hosts` (removed after the run). L's own cache is empty:
`rm -rf ~/.cache/corridor/bridges`.

1. On L: `cargo run --example chat -- you@M` → `-- the remote is downloading the bridge (attempt 1 of 3)`, then
   `attempt 2`, then `attempt 3`, 1 s and 2 s apart; then `-- downloading the bridge (attempt 1 of 3)`; then
   `-- installing the bridge: 0%` to `100%`; then `-- connected …`.
2. On L: `ls ~/.cache/corridor/bridges/<version>/` → the build, named by its target.
3. Make the remote fresh again and connect again → no `downloading the bridge` line of the client's own: the cached
   build is uploaded.

**Pass:** the three sources tried in the design's order (§6.1), each shown, and the chat works.

### 2.4 A Mac as the client (must)

**Devices:** M as the client, S as the remote. **Setup:** S fresh, in M's `known_hosts`, `chat serve` running; M's
key in its agent (the Keychain's, if that is how M is set up).

1. On M: `cargo run --example chat -- you@S` → `-- the remote is downloading the bridge (attempt 1 of 3)`, then
   `-- connected to you@… (linux x86_64, bridge <version>)`.
2. Chat both ways.

**Pass:** as 2.1, from macOS's `ssh`, with no password or passphrase asked in the terminal.

### 2.5 An app built against the published crate (must)

What a user of corridor gets: the crate from crates.io, with the release's Linux bridges inside it.

**Devices:** L or M as the client; S (x86-64) and A (arm64) as remotes, both fresh, `chat serve` running on each.
**Setup:** outside this repository, a new Cargo project that depends on `corridor = "<version>"` from crates.io and
whose `src/` is a copy of `examples/chat/`'s files (with `clap`, `tokio` and `serde` as its `Cargo.toml` needs).

1. `cargo run -- you@S` → `-- installing the bridge: 0%` to `100%`, then `-- connected … (linux x86_64, bridge
   <version>)`, with no download line: the build was inside the client.
2. `cargo run -- you@A` → the same, with `(linux aarch64, …)`.
3. Chat both ways on each.

**Pass:** both installs come from the embedded builds, and both bridges run (a static build on whatever libc the
remote has: try an old distribution and Alpine if at hand).
**Note:** the remote's distribution and its libc; the upload's time over the link used.

### 2.6 The user's own SSH setup (should)

**Devices:** L or M as the client; S, and a second machine as a jump host. **Setup:** in `~/.ssh/config`, an alias
for S with a port other than 22, `ProxyJump` through the jump host, an `IdentityFile` whose key has a passphrase
held by the agent; a hardware key or a password manager's agent (1Password's, say) if that is what the user uses.

1. `ssh <alias> true` → works, as the user's terminal does it.
2. `cargo run --example chat -- <alias>` → `-- connected …`; chat both ways.
3. Pull the jump host off the network → `-- not connected (…); reconnecting (attempt 1)`; put it back →
   `-- connected …` and `(reconnected; messages may have been missed)`.

**Pass:** every host the terminal reaches, corridor reaches, with nothing asked that the terminal doesn't ask.
**Note:** any prompt that appeared (a hardware key's touch is expected; a passphrase prompt isn't).

### 2.7 A login shell that prints, or isn't POSIX (should)

**Devices:** L as the client, S as the remote. **Setup:** on S, `echo "welcome to S"` at the top of `~/.bashrc`
(and of `~/.profile`); for the second run, the user's login shell changed to `fish` (`chsh -s`), with an `echo` in
its `config.fish`.

1. `cargo run --example chat -- you@S` with the noisy `bash` → `-- connected …`; chat both ways.
2. The same with `fish` as the login shell, on a fresh remote → the install and `-- connected …`.

**Pass:** connected both times, the printed text nowhere in the chat.

### 2.8 Hosts that should be refused (must)

**Devices:** L as the client, S as the remote (a throwaway VM, for step 3).

1. **An unknown host.** Remove S from `~/.ssh/known_hosts` (`ssh-keygen -R S`). `cargo run --example chat -- you@S` →
   `-- failed: the remote's host key isn't known yet (its fingerprint is SHA256:…); /retry once it is fixed`, and no
   retry by itself. On S, `ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub` → the same fingerprint. `ls
   ~/.local/share/corridor` on a fresh S → nothing: nothing ran there.
2. **Known again.** `ssh you@S true`, accepting the key, then `/retry` in the client → `-- connected …`.
3. **A changed key.** On S, as root: `rm /etc/ssh/ssh_host_*`, `ssh-keygen -A`, restart `sshd`; then
   `pkill -f 'corridor/bridge-'`, since a restarted `sshd` keeps the sessions it has → the client connects again, and
   `-- failed: the remote's host key changed; /retry once it is fixed`; `/retry` → the same. `~/.ssh/known_hosts`
   on L is unchanged.
4. **A password-only account.** An account on S with a password and no authorized key:
   `cargo run --example chat -- other@S` → `-- failed: the login was refused: …`, with no password prompt.

**Pass:** each failure is final until the user acts, names what happened, and nothing was written to the user's own
`known_hosts`.

The chat example over the system's `ssh` can't confirm a key through corridor (§10, G1); 3.1 does, over Direct SSH.

## 3. Direct SSH from a desktop

`chat-direct` is the phone's path in a terminal: `cargo run --example chat-direct --features direct-ssh -- <host>
<user>`.

### 3.1 The first connection: key, fingerprint, password (must)

**Devices:** L as the client, M as the remote with Remote Login on (then S, for an `sshd` on Linux).
**Setup:** a fresh client and a fresh remote (§1.2); `chat serve` running on the remote.

1. Run it with M's `.local` name → `-- a new key, SHA256:…, kept in …/key`, and the command that adds it on the
   host. Don't run that command yet.
2. → `-- the host's key is SHA256:…`. On M: `ssh-keyscan -t ed25519 localhost | ssh-keygen -lf -` → the same
   fingerprint. Type `yes`.
3. → `-- the host didn't take the key (…)`, and a password prompt with no echo. Type M's login password →
   `-- connected …` (after the remote's download, as 2.2, the first time). Chat both ways.
4. Quit. Run the key's command on M. Run the client again → `-- connected …` with no question at all.
5. `ls -la ~/.local/share/chat-direct` → `key` mode 0600; `corridor/known_hosts` mode 0600, one line.

**Pass:** each step asked once and only once; the password is never shown or written (`grep -r` for it under the
client's folder finds nothing).
**Note:** the time from the command to `connected` by name and by address (a `.local` name's unroutable IPv6 address
should cost a quarter of a second, not the attempt).

### 3.2 A changed host key is a hard stop (should)

**Devices:** as 3.1, connected once. **Setup:** S's keys regenerated as in 2.8's step 3; or, with no root, the
pinned line in `corridor/known_hosts` replaced by another machine's key under the same host name.

1. Run the client → `-- failed: the remote's host key changed; /retry once it is fixed`. `/retry` → the same. The
   example offers no way to accept it.

**Pass:** no connection, no question, the known-hosts file unchanged.

## 4. Tailscale

The system's `ssh` to a Tailscale SSH host hasn't been tried on a real tailnet yet (the design's §10); 4.1 and 4.2
are that run.

### 4.1 A Tailscale SSH host over the system's `ssh`, let in by policy (must)

**Devices:** L (or M) as the client, on the tailnet; T as the remote. **Setup:** the tailnet's SSH policy has a rule
with `"action": "accept"` for this user to T; T's own `sshd` stopped, or its port 22 closed to L, so only Tailscale
SSH can answer; T fresh; `chat serve` running on T; no key of L's in T's `authorized_keys`.

1. `ssh you@<T's MagicDNS name> true` → asks about T's host key once; accept it.
2. `cargo run --example chat -- you@<T's MagicDNS name>` → the install, then `-- connected …`, with no key, password
   or URL. Chat both ways.

**Pass:** connected on the tailnet's word alone.
**Note:** which name was used (the MagicDNS name, not the OS host name), `tailscale version` on both.

### 4.2 The same with an approval (check mode) (must)

**Setup:** as 4.1, the rule changed to `"action": "check"`, with a check period short enough that a check is due.

1. Run the client → `-- connecting`, then `-- approve the login at https://login.tailscale.com/…`.
2. Wait **three minutes** without opening it → still `approve the login at …`, the same URL, no `reconnecting`.
3. Open the URL in a browser and approve → `-- connected …` within a few seconds, by itself. Chat both ways.
4. Quit and run again, inside the check period → `-- connected …` with no URL.
5. Stay connected past the check period, then cut and restore the network → what the client shows: a new
   `approve the login at …` is expected.

**Pass:** the URL is `https:`, shown once, held as long as the server holds it, and the login goes on with no
action in the client.
**Note:** the banner's exact line (from `ssh -v`), and step 5's outcome, which the design doesn't promise.

### 4.3 An approval that never comes (should)

**Setup:** as 4.2.

1. Run the client and don't approve → note when the state leaves `approve the login at …`, and to what:
   `-- failed: the login was refused: …`, or `-- not connected (…); reconnecting`, then a new URL.

**Pass:** the client ends up in a state that says what happened, and never hangs silently.
**Note:** **how long Tailscale holds an unapproved login**: the design records it as not measured (§4.5).

### 4.4 Direct SSH to a Tailscale SSH host (should)

**Devices and setup:** as 4.1, then 4.2, with `chat-direct <T's MagicDNS name> you` from L.

1. With the `accept` rule → the host key's question (compare the fingerprint on T), then `-- connected …`, with no
   password asked and the key never added on T.
2. With the `check` rule → `-- approve the login at https://…`; approve → `-- connected …`.

**Pass:** as 4.1 and 4.2: both SSH clients behave alike against the real server.

### 4.5 A tailnet machine with its own `sshd` (should)

**Devices:** L as the client, M as the remote, with the Tailscale app (which can't serve SSH) and Remote Login on.

1. `cargo run --example chat -- you@<M's MagicDNS name>` → `-- connected …`, with L's key, as on the LAN.
2. `chat-direct <M's MagicDNS name> you` → key or password, as 3.1.
3. Take L off the LAN, onto a phone's hotspot, Tailscale still up → both still connect.

**Pass:** the tailnet is only the network; the login is `sshd`'s.

## 5. A phone

`chat-android` on P, `chat serve` on the remote. The phone's log (`adb logcat -s corridorchat`) is kept for every
run. The run before 0.2.0 (the design's §4.5) covered 5.1 to 5.4 once; they are repeated on the version under test.

### 5.1 The first connection, on the LAN (must)

**Devices:** P as the client, M as the remote (Remote Login on), on the same Wi-Fi. **Setup:** the app's storage
cleared; M fresh.

1. Open the app; give M's `.local` name, the user and port 22 → the key's command shows, with its copy button.
2. Connect → a dialog with M's fingerprint; compare it on M (`ssh-keyscan -t ed25519 localhost | ssh-keygen -lf -`);
   trust it.
3. → the status line says the host didn't take the key, and a dialog asks for the password; give it → connected.
4. Send `hello` → `me: hello`, then `✓ (… ms)`; type in `chat serve` → `them: …` on the phone.
5. Run the key's command on M; close and open the app → connected with no question.
6. The same against M's address instead of its name.

**Pass:** each question once; the chat both ways.
**Note:** the ACK times on Wi-Fi; the time from Connect to connected.

### 5.2 The phone sleeps, and the app leaves the screen (must)

**Setup:** connected as 5.1.

1. Lock the phone for 10 s, unlock → the status line shows why it wasn't connected, then connected within a second
   or two of unlocking; `(reconnected; messages may have been missed)` once.
2. Lock it for 10 minutes, with a message typed in `chat serve` meanwhile → on unlocking, connected within a second
   or two, not after a minute's backoff; `(reconnected…)` once; the message typed meanwhile doesn't arrive, which is
   the chat's own design.
3. Switch to another app for a minute and back → the same.
4. Send a message, and lock the phone at once → on unlocking, the message shows `✓` or `✗ the link to the remote was
   lost`, never neither.

**Pass:** back within two seconds of the screen each time; one `(reconnected…)` per loss; no message left without
an outcome.
**Note:** the time from unlock to connected; the attempt number the status line showed.

### 5.3 The network changes under the app (must)

**Devices:** P as the client, T or M as the remote, **over the tailnet**, so the remote stays reachable from any
network.

1. Connected on Wi-Fi; turn Wi-Fi off (cellular takes over) → not connected, with a reason, then connected, without
   touching the app.
2. Turn Wi-Fi on again → it stays connected, or reconnects once.
3. Airplane mode on for 30 s, then off → not connected with a reason; connected within a few seconds of the network
   coming back.
4. Walk out of Wi-Fi's range with cellular on, and back → as steps 1 and 2.
5. In a place with no signal for five minutes (an elevator, a basement) → connected within a few seconds of the
   signal's return, not at the end of a minute's backoff.

**Pass:** every change ends connected with no action by the user; each loss shows one `(reconnected…)`.
**Note:** the time from the network's return to connected, for each step; the reasons the status line gave.

### 5.4 A Tailscale approval in the phone's browser (must)

**Devices:** P as the client, T as the remote. **Setup:** the `check` rule of 4.2; the app's storage cleared.

1. Connect to T's MagicDNS name → the fingerprint dialog; trust it → the approval button.
2. Tap it → the browser opens the URL; approve; come back to the app → connected, with no second URL.
3. Close and open the app inside the check period → connected with no approval.

**Pass:** one approval, and the app connected after coming back from the browser.

### 5.5 A Linux remote from the phone (should)

**Devices:** P as the client; S or A as the remote, fresh, `chat serve` running.

1. Connect, as 5.1 → the status line shows the install (an upload from the phone when the app's build carries the
   remote's platform, else the remote's own download), then connected.

**Pass:** the bridge is installed from a phone, which has no `curl` of its own.
**Note:** which source the install used, and its time on Wi-Fi and on cellular.

## 6. A connection that drops, on desktops

### 6.1 The network goes and comes back (must)

**Devices:** L (a laptop, on Wi-Fi) as the client, S as the remote. **Setup:** connected with `chat`.

1. Turn Wi-Fi off → within a minute, `-- not connected (…); reconnecting (attempt 1)`, the reason in words; the
   attempts go on, further apart, up to a minute.
2. Type a message while it is off → `✗ …`, at once or when the attempt fails, never a hang.
3. Turn Wi-Fi on → `-- connected …` (at the next attempt, or at once after `/retry`), then `(reconnected; messages
   may have been missed)`, once. Chat both ways.
4. `/offline` → `-- offline; /retry to connect`, and no attempts. On S, `pgrep -fl 'corridor/bridge-'` → none.
   `/retry` → `-- connected …`.
5. Close the laptop's lid for 10 minutes, open it → reconnecting, then connected, with one `(reconnected…)`.

**Pass:** every loss is noticed within a minute, said in words, and ends connected again; `Resubscribed` comes once
per loss.
**Note:** the time from Wi-Fi off to the first `not connected` (the design's keep-alives give 45 to 60 s), the
reasons shown, and the time from Wi-Fi on to connected.

### 6.2 The remote side stops and starts (should)

**Setup:** connected as 6.1.

1. Ctrl-C `chat serve` on S → on L, `-- not connected (…); reconnecting`, the reason naming the remote side or the
   endpoint, not the network.
2. Start `chat serve` again → `-- connected …`, `(reconnected…)` once.
3. On S: `pkill -f 'corridor/bridge-'` → `-- not connected (…); reconnecting`, the reason saying the bridge ended;
   then connected again by itself.
4. Reboot S, with `chat serve` started again after it → the same, through the attempts.

**Pass:** each reason tells the three apart: the network, the bridge, the app's remote side.

### 6.3 Left connected overnight (should)

**Devices:** L as the client (not sleeping), S as the remote; and the same to T, across its check period.

1. Leave `chat` connected for 12 hours, a message sent each way at the start and at the end.

**Pass:** the last messages arrive; the output shows every loss in between with its reason, and nothing else.
**Note:** how many times it reconnected, and why; the client's and the bridge's memory at the start and the end
(`ps -o rss`).

## 7. Each endpoint kind on a real remote

**Devices:** L as the client, S as the remote; then M as the remote, for a library on macOS. Each README in
`examples/` has the setup.

### 7.1 A TCP port: chat-tcp (must)

1. `chat-tcp serve` on S; `cargo run --example chat-tcp -- you@S` → `-- connected …`; chat both ways.
2. From a third machine: `nc -vz S 47341` → refused: the port listens on the loopback address only.

### 7.2 A command: chat-cli (must)

1. `chat-cli` copied to `~/.local/bin/chat-cli` on S, `chat-cli say` running there;
   `cargo run --example chat-cli -- you@S` → `-- connected …`; chat both ways.
2. Stop `say`; send a message → still `✓`; `tail ~/.local/share/chat/inbox` on S → the message.
3. Ctrl-D on L → on S, `pgrep -fl chat-cli` → no `endpoint subscribe` process left.
4. Remove `~/.local/bin/chat-cli` on S and connect → the remote side isn't available, with a reason naming the
   command.

### 7.3 A library: chat-lib (must)

1. The library built on S and copied to `~/.local/lib/libchat.so`, `chat-lib say` running;
   `cargo run --example chat-lib -- you@S` → `-- connected …`; chat both ways.
2. The same with M as the remote: the `.dylib` built on M, installed under the name `libchat.so`.

**Pass, for all three:** the chat works as it does over a Unix socket, and quitting the client leaves no process of
corridor's or the example's endpoint on the remote.

## 8. The wrong thing at the endpoint

**Devices:** L as the client, S as the remote. The examples carry one version, so 8.1 needs a second checkout with
an edit that is never committed (§10, G2).

### 8.1 An app's two sides at different versions (must)

**Setup:** a second checkout of the same commit, with `VERSION` changed to `2` in `examples/chat/link.rs`; `chat`
built from each.

1. **An old client.** `chat serve` from the version-2 build on S; the version-1 client on L →
   `-- failed: this app is version 1, too old for its remote side (2): …`, saying to update this app; no retry by
   itself.
2. **An old remote side.** The version-1 `chat serve` on S; the version-2 client on L →
   `-- failed: the app's remote side is version 1, too old for this app (2): …`, saying to update the app on the
   remote. `chat serve`'s terminal logs which side is too old.
3. **In range.** In the version-2 checkout, `const COMPATIBLE: u32 = 1;` added to `ChatLink`'s `Protocol`, and
   `chat` built again. Its `chat serve` on S with the version-1 client on L → `-- connected …`; its client on L with
   the version-1 `chat serve` on S → `-- connected …`. Chat both ways each time.

**Pass:** each message names exactly one side to update, and reads right to someone who has never heard of
corridor.
**Note:** the messages, word for word.

### 8.2 A remote side built with the previous corridor release (should)

**Setup:** a checkout of the previous release's tag; its `chat serve` on S. The client from the version under test.

1. `cargo run --example chat -- you@S` → `-- connected …`; chat both ways. Then the other way round: the previous
   release's client against this version's `chat serve`.

**Pass:** connected both ways whenever the changelog says the wire didn't change; otherwise the error names
corridor, and the side to update.

### 8.3 Another app at the endpoint (should)

**Setup:** on S, `fetch serve` running and no `chat serve`; the chat's socket a link to the fetcher's:
`mkdir -p ~/.local/share/chat && ln -sf ~/.local/share/fetch/fetch.sock ~/.local/share/chat/chat.sock`.

1. `cargo run --example chat -- you@S` → `-- failed: the Unix socket ~/.local/share/chat/chat.sock is the app fetch,
   not chat: check the endpoint`.

### 8.4 Something that isn't corridor (should)

1. **A server that waits.** On S: `python3 -m http.server 47341 --bind 127.0.0.1`, and no `chat-tcp serve`.
   `cargo run --example chat-tcp -- you@S` → `-- waiting for the app's remote side; /offline to stop`, then after
   15 s `-- not connected (the app's remote side didn't answer: the loopback TCP port 47341 took the connection and
   sent nothing in 15 s); reconnecting (attempt 1)`, and the same on each attempt. `/offline` while it waits →
   `-- offline; /retry to connect` at once.
2. **A server that writes first.** On S: `nc -l 127.0.0.1 47341 < /etc/hostname` →
   `-- failed: the loopback TCP port 47341 doesn't speak corridor (…): check the endpoint`.
3. **A file that isn't a library.** On S: `cp /etc/hostname ~/.local/lib/libchat.so`.
   `cargo run --example chat-lib -- you@S` →
   `-- failed: the library ~/.local/lib/libchat.so doesn't speak corridor (…): check the endpoint`.

**Pass, for 8.3 and 8.4:** each names the endpoint and what happened, and the client neither hangs nor shows a garbled
message. What doesn't speak corridor is final until the user acts; a server that never answers is retried, since a
stuck app's remote side looks the same, and the wait can be stopped.

## 9. Bulk data, a slow link, and sharing a remote

**Setup, for 9.1 to 9.3:** `fetch serve` on the remote, and a 1 GiB file there:
`dd if=/dev/urandom of=~/big.bin bs=1M count=1024`, its `sha256sum` noted.

### 9.1 A large download on a fast link (must)

**Devices:** L as the client, S as the remote, on the LAN (wired if possible).

1. `time scp you@S:big.bin /tmp/big.scp` → note the rate.
2. `cargo run --release --example fetch -- you@S get big.bin /tmp/big.bin` → the progress line counts up to
   `1024.0 MiB`; `sha256sum /tmp/big.bin` → the remote's sum.
3. During it, on both machines: `ps -o rss -p <pid>` of the client and of the bridge, a few times.

**Pass:** the file is whole; the client's and the bridge's memory stay flat (a few MiB, not growing with the file).
**Note:** corridor's rate beside `scp`'s over the same link. No target is set here: the number is what the run is
for.

### 9.2 A download and a chat at once, on a slow link (must)

**Devices:** L (a laptop) as the client, on **the phone's cellular hotspot**; S as the remote, `chat serve` and
`fetch serve` both running.

1. Chat alone: send ten messages → note the ACK times.
2. Start `fetch … get big.bin` in a second terminal, and send ten messages while it runs → each `✓`, the ACK times
   near step 1's.
3. Let the download finish (or stop it after 100 MiB with Ctrl-C) → a finished file has the remote's sum; a stopped
   one leaves no `.part`.

**Pass:** the chat stays usable during the download.
**Note:** the hotspot's rate and latency (`ping S`), the ACK times before and during, the download's rate.

The two examples are two clients, so two connections and two bridges: this shows a busy link, not one connection
carrying both (§10, G3).

### 9.3 The link drops mid-download (must)

**Devices:** L on Wi-Fi as the client, S as the remote.

1. Start the download of 9.1; at about a quarter, turn Wi-Fi off → within a minute,
   `link lost (…); reconnecting (attempt 1)`, then the download ends with `the link dropped during the download, and
   corridor doesn't resend on its own: run get again`.
2. `ls /tmp/big.bin*` → nothing: no `.part` left. On S, once the network is back: `pgrep -fl 'corridor/bridge-'` →
   none.
3. Turn Wi-Fi on and run `get` again → the whole file, with the remote's sum.

**Pass:** the loss is noticed, said, and leaves nothing half-written on either side.
**Note:** the time from Wi-Fi off to `link lost`.

### 9.4 Two apps, one bridge (should)

**Devices:** L as the client, S as the remote, fresh; `chat serve` and `fetch serve` running.

1. `cargo run --example chat -- you@S` → the install, then connected.
2. In a second terminal, `cargo run --example fetch -- you@S ls` → the listing, with no install line.
3. On S: `ls ~/.local/share/corridor` → one `bridge-<version>`; `pgrep -fl 'corridor/bridge-'` → two processes while
   both clients run.
4. A second `chat` client from M to the same S at the same time → both chats get their ACKs.

**Pass:** one file, a process per connection, and no client disturbing another.

### 9.5 Four corridor versions on one remote (could)

**Devices:** L as the client, S as the remote, fresh. **Setup:** checkouts of four release tags, oldest first.

1. From each checkout in turn, `cargo run --example chat -- you@S`, quitting after `connected`.
2. On S: `ls ~/.local/share/corridor` → the three most recently used bridges; the oldest is gone.
3. Connect from the oldest checkout again → it installs again and connects.

**Pass:** never more than three, and an app on an old corridor still works.

## 10. What the examples can't show yet

To decide in this review: each is either a small change to an example (a task) or left out of acceptance.

| | Gap | What it would take |
|---|---|---|
| **G1** | `chat` over the system's `ssh` never calls `trust_host_key`, so confirming a host key through corridor, and corridor's own known-hosts file for `Target::ssh`, are only tried in CI | the fingerprint question `chat-direct` asks, in `chat` too |
| **G2** | the examples have one `VERSION` and no `COMPATIBLE`, so 8.1 edits a checkout | flags on the chat (`--version N --compatible N`), for both parts |
| **G3** | no example makes calls during a bytes stream on one connection, or opens many streams at once, so the design's "interactive before bulk" is only measured by the KPIs bench, on one machine | a `fetch get` that also lists a folder every second and prints each call's time |
| **G4** | no example runs on Windows (they are `cfg(unix)`), so Windows as the client's machine isn't tried by hand | a client-only build of `chat` on Windows |
| **G5** | there is no iOS example: iOS only builds in CI | an iOS twin of `chat-android` |
| **G6** | `chat-android` has no bytes stream, so a download on a phone across a network change isn't tried | a download in the Android example |

Left out on purpose: Windows, FreeBSD, Docker and WSL remotes (not supported yet), and everything §10 of the design
already checks in `cargo test` or CI.
