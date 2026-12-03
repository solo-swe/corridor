//! The KPIs of [ADR 0001](../docs/adr/0001-kpis.md), each beside its baseline, over every transport this machine
//! has: `cargo bench --bench kpis`. With `-- --check`, it also fails when a result CI gates on misses its target. The
//! results go to `target/kpis.json` as well.
//!
//! This binary is also the bridge it measures: started as `<binary> corridor`, it serves the scenario suite's
//! protocol, through the scenario suite's fixtures.

#[cfg(unix)]
#[path = "support/echo.rs"]
mod echo;
#[cfg(unix)]
#[allow(
    dead_code,
    reason = "shared with the scenario suite, which uses all of it"
)]
#[path = "../tests/scenarios/fixture.rs"]
mod fixture;
#[cfg(unix)]
#[path = "kpis/measure.rs"]
mod measure;
#[cfg(unix)]
#[allow(
    dead_code,
    reason = "shared with the scenario suite, which uses all of it"
)]
#[path = "../tests/scenarios/protocol.rs"]
mod protocol;
#[cfg(unix)]
#[path = "kpis/report.rs"]
mod report;
#[cfg(unix)]
#[path = "support/stats.rs"]
mod stats;

use std::alloc::System;
use std::process::ExitCode;

use cap::Cap;

/// Counts the heap this process holds, for KPI 2.
#[global_allocator]
static HEAP: Cap<System> = Cap::new(System, usize::MAX);

#[cfg(unix)]
fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("corridor") {
        return corridor::bridge::run::<protocol::Notes, _>(protocol::Handler::default());
    }
    let check = std::env::args().any(|arg| arg == "--check");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut report = report::Report::default();
    for transport in fixture::Transport::available() {
        runtime.block_on(measure::all(transport, &mut report));
    }
    let target = std::env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "target".into());
    let path = std::path::Path::new(&target).join("kpis.json");
    report.write(&path);
    println!("\nwritten to {}", path.display());

    let missed = report.missed_gates();
    if check && !missed.is_empty() {
        println!("\n{} gated KPI(s) missed their targets", missed.len());
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// The fixtures need a POSIX `sh`: nothing is measured on Windows yet.
#[cfg(not(unix))]
fn main() -> ExitCode {
    println!("the KPIs need a POSIX sh: none are measured on this platform");
    ExitCode::SUCCESS
}
