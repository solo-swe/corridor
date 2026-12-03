+++
id = "01a23ab2-746e-732b-8471-1570d11efa04"
number = 12
title = "Benchmarks of the KPIs, the first numbers, and a KPI job in CI"
status = "approved"
tasks = ["COR-13"]
author = "claude:3d78b292"
reviewers = []
created = 2026-12-03T06:58:23Z
updated = 2026-12-03T07:23:49Z
+++

The benchmarks of ADR 0001's KPIs, the first numbers, and the ADR updated with your four decisions from the session.

**Dev dependencies** (all agreed in the session; `cargo deny` passes):
- criterion 0.8, `cargo_bench_support` only;
- proptest 1.12, `std` only (used by COR-20);
- `cap` 0.1, the counting allocator.

**`benches/kpis.rs`** is a custom harness, and it is what CI gates on.
- Like the scenario suite, the binary is also the bridge (`<binary> corridor`), and it reuses `tests/scenarios/fixture.rs` and `protocol.rs` through `#[path]`.
- It measures all four KPIs, each beside its `cat` baseline in the same run, and reports p50/p99 from sorted samples.
- It prints a table and writes `target/kpis.json`.
- `-- --check` exits 1 only when a gated KPI misses its target and isn't a known miss.

**`benches/throughput.rs`** runs bulk (with its baseline) and events under criterion, for its statistics and its run-to-run comparison.

**The shared fixture** gains two things:
- `Fixture::cat()`, the baseline command: `cat` started the way the transport starts the bridge;
- `Call::Fill(len)`, a bytes stream of one repeated 32 KiB piece. With `pattern()`, the bridge would spend CPU generating 64 MiB per run, which `cat` doesn't, and that would bias the bulk share against corridor.

**The ADR** changes as you decided:
- the 2× rule applied to the targets;
- events per second recorded, with the share dropped;
- resubscribe measured from `retry()` to the first event. `Resubscribed` itself comes as soon as the subscription is queued again, before the bridge has it, so it measured 0 ms;
- bulk is a known miss with task COR-19: reported, but not failing `--check` until that task removes the mark.

A table of the first numbers is in the ADR.

**CI**, which needs your agreement: a new `KPIs` job on ubuntu-24.04 that runs `cargo bench --bench kpis -- --check` and uploads `target/kpis.json` with `actions/upload-artifact`, pinned to v7.0.2's SHA. The benches are already built on all three OSes by `cargo build --all-targets`. The first CI run gives the Linux numbers, which go into the ADR.

**Found along the way:** bulk runs at 64–75% of `cat` (COR-19), and the results vary noticeably between runs.

Checked on macOS: clippy `-D warnings`, fmt, `cargo test`, `cargo doc`, `cargo deny`, and `cargo bench --bench kpis -- --check` run five times plus the criterion bench.
