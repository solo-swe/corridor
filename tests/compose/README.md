# The acceptance run

`cargo make acceptance` runs corridor against real SSH servers in Docker Compose and writes a Markdown report. Run it
after a large change, and before a release. It needs Docker with Compose and cargo-make (`cargo install cargo-make`),
and nothing else: everything runs in containers, so this machine's own `~/.ssh` is never read or written.

It runs:

1. **The real-SSH suites:** `tests/ssh.rs` and the scenarios (`tests/scenarios.rs`), over every transport, as CI's
   SSH job runs them. Each test runs on its own, 3 rounds. The tests that install the bridge on a fresh home, which
   is where a missing bridge is found, run 20 times in all.
2. **The acceptance scenarios** of [docs/acceptance.md](../../docs/acceptance.md) that run in containers
   (`tests/acceptance.rs`): the example apps driven as a person runs them, over the system's `ssh` and corridor's own
   SSH client, against a Linux server on a network of its own. The link is cut and slowed for real.

The report is written to `target/acceptance/<UTC time>/report.md`, with every test's log beside it, and
`target/acceptance/latest` names the last run. A report is committed only when a release is checked.

`CORRIDOR_ACCEPTANCE_ROUNDS`, `CORRIDOR_ACCEPTANCE_STRESS` and `CORRIDOR_ACCEPTANCE_PARTS` (`1 2` by default) change
what runs.

## The containers

| Service | What it is |
|---|---|
| `client` | Ubuntu 24.04 with the pinned toolchain: builds corridor, runs every test, and cuts its own link to `remote` with `iptables` |
| `sshd` | the test sshd of `tests/sshd`, sharing the client's network and process IDs, as CI runs it (`sshd.sh` stops it when `tests/ssh.rs` asks) |
| `remote` | a Linux server with OpenSSH's `sshd` on port 22, where the scenarios run the example apps' remote sides; its user may use `sudo` |
| `keys` | makes the run's keys afresh, then exits |

Images are pinned by digest and their packages by a dated snapshot of Ubuntu's archive, as in `tests/sshd`. The build
and the cargo registry stay in volumes between runs, so a run builds only what changed.

| File | |
|---|---|
| `run.sh` | runs on this machine: builds and starts the containers, runs `inside.sh`, takes them down |
| `inside.sh` | runs in `client`: sets up `ssh`, builds, runs both parts, each test timed |
| `report.sh` | writes the report from what `inside.sh` recorded |
