//! The throughputs of [ADR 0001](../docs/adr/0001-kpis.md)'s KPIs 3 and 4 under criterion, bulk beside its `cat`
//! baseline, for criterion's statistics and its comparison with the last run: `cargo bench --bench throughput`. The
//! share the ADR gates on comes from `benches/kpis.rs`, which measures both sides in the same run.
//!
//! This binary is also the bridge it measures: started as `<binary> corridor`, it serves the scenario suite's
//! protocol.

#[cfg(unix)]
#[allow(
    dead_code,
    reason = "shared with the KPIs' benchmark, which uses all of it"
)]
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
#[allow(
    dead_code,
    reason = "shared with the scenario suite, which uses all of it"
)]
#[path = "../tests/scenarios/protocol.rs"]
mod protocol;

use std::process::ExitCode;

#[cfg(unix)]
fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("corridor") {
        return corridor::bridge::run::<protocol::Notes, _>(protocol::Handler::default());
    }
    let mut criterion = criterion::Criterion::default()
        .sample_size(10)
        .configure_from_args();
    for transport in fixture::Transport::available() {
        measure::bulk(&mut criterion, transport);
        measure::events(&mut criterion, transport);
    }
    criterion.final_summary();
    ExitCode::SUCCESS
}

/// The fixtures need a POSIX `sh`: nothing is measured on Windows yet.
#[cfg(not(unix))]
fn main() -> ExitCode {
    println!("the benchmarks need a POSIX sh: none run on this platform");
    ExitCode::SUCCESS
}

#[cfg(unix)]
mod measure {
    //! Each throughput, corridor's and its baseline's, in one criterion group.

    use std::time::{Duration, Instant};

    use corridor::{Client, Update};
    use criterion::{Criterion, Throughput};
    use tokio::io::AsyncReadExt;
    use tokio::runtime::Runtime;

    use crate::echo::Echo;
    use crate::fixture::{Fixture, Remote, Transport};
    use crate::protocol::{Call, Notes, Watch};

    /// A bulk stream's bytes.
    const BULK: usize = 64 * 1024 * 1024;
    /// Events in a subscription's run.
    const EVENTS: u32 = 100_000;

    fn runtime() -> Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    /// KPI 4's throughput: a 64 MiB bytes stream, and `cat` streaming as many bytes.
    pub fn bulk(criterion: &mut Criterion, transport: Transport) {
        let runtime = runtime();
        let fixture = Fixture::new(transport, Remote::Installed);
        let (client, mut echo) =
            runtime.block_on(async { (fixture.client::<Notes>(), Echo::start(&fixture)) });
        let mut group = criterion.benchmark_group(format!("bulk/{}", transport.name()));
        group.throughput(Throughput::Bytes(BULK as u64));
        group.bench_function("corridor", |b| {
            b.iter_custom(|runs| {
                (0..runs)
                    .map(|_| runtime.block_on(download(&client)))
                    .sum::<Duration>()
            });
        });
        group.bench_function("baseline", |b| {
            b.iter_custom(|runs| {
                (0..runs)
                    .map(|_| runtime.block_on(echo.stream(BULK)))
                    .sum::<Duration>()
            });
        });
        group.finish();
        runtime.block_on(client.close());
    }

    /// KPI 3's throughput: 100,000 small events through one subscription. It has no baseline: `cat`'s raw bytes
    /// can't measure a cost paid per event (ADR 0001).
    pub fn events(criterion: &mut Criterion, transport: Transport) {
        let runtime = runtime();
        let fixture = Fixture::new(transport, Remote::Installed);
        let client = runtime.block_on(async { fixture.client::<Notes>() });
        let mut group = criterion.benchmark_group(format!("events/{}", transport.name()));
        group.throughput(Throughput::Elements(u64::from(EVENTS)));
        group.bench_function("corridor", |b| {
            b.iter_custom(|runs| {
                (0..runs)
                    .map(|_| runtime.block_on(subscription(&client)))
                    .sum::<Duration>()
            });
        });
        group.finish();
        runtime.block_on(client.close());
    }

    async fn download(client: &Client<Notes>) -> Duration {
        let started = Instant::now();
        let mut stream = client.bytes(Call::Fill(BULK)).unwrap();
        let mut buffer = vec![0; 64 * 1024];
        while stream.read(&mut buffer).await.unwrap() > 0 {}
        started.elapsed()
    }

    async fn subscription(client: &Client<Notes>) -> Duration {
        let started = Instant::now();
        let mut events = client.subscribe(Watch::Count(EVENTS)).unwrap();
        for _ in 0..EVENTS {
            match events.next().await {
                Some(Ok(Update::Event(_))) => {}
                other => panic!("expected an event, got {other:?}"),
            }
        }
        started.elapsed()
    }
}
