//! The four KPIs of ADR 0001 over one transport, each beside its baseline.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use corridor::{Client, State, Update};
use tokio::io::AsyncReadExt;

use crate::echo::{Echo, READ, RawRoute};
use crate::fixture::{Fixture, Remote, Transport, wait_for};
use crate::protocol::{Call, Notes, Watch};
use crate::report::{Report, Row, Target};
use crate::stats::{Latency, median};

/// Samples per latency.
const SAMPLES: usize = 1000;
/// Samples per cold latency, each a new connection.
const COLD: usize = 100;
/// Runs per throughput.
const RUNS: usize = 10;
/// Reconnects measured for resubscribing.
const RECONNECTS: usize = 10;
/// Calls made before measuring, so the connection is warm.
const WARM_UP: usize = 20;
/// A large payload.
const LARGE: usize = 1024 * 1024;
/// Events in a subscription's run.
const EVENTS: u32 = 100_000;
/// A bulk stream's bytes.
const BULK: usize = 64 * 1024 * 1024;
/// A `DATA` frame's largest payload.
const FRAME: usize = 128 * 1024;
/// Streams open at once, the most a connection takes.
const STREAMS: usize = 64;

/// Measures every KPI over `transport`.
pub async fn all(transport: Transport, report: &mut Report) {
    let cold_baseline = round_trip(transport, report).await;
    memory(transport, report).await;
    subscriptions(transport, report, cold_baseline).await;
    bulk(transport, report).await;
}

/// A small call: its request is 64 bytes of JSON, and its reply about as many.
fn small() -> Call {
    Call::Echo("x".repeat(53))
}

fn large() -> Call {
    Call::Echo("x".repeat(LARGE))
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1e3
}

fn us(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1e6
}

/// KPI 1, cold and warm. Gives the cold baseline, which KPI 3's resubscribe takes out too.
async fn round_trip(transport: Transport, report: &mut Report) -> Latency {
    let name = transport.name();
    let fixture = Fixture::new(transport, Remote::Installed);
    let small_bytes = vec![b'x'; 64];
    let large_bytes = vec![b'x'; LARGE];

    let mut cold = Vec::with_capacity(COLD);
    let mut cold_baseline = Vec::with_capacity(COLD);
    for _ in 0..COLD {
        let request = small();
        let started = Instant::now();
        let client = fixture.client::<Notes>();
        client.call(request).await.unwrap();
        cold.push(started.elapsed());
        client.close().await;
        cold_baseline.push(Echo::cold(&fixture, &small_bytes).await);
    }
    let cold_baseline = Latency::of(cold_baseline);
    let cold = Latency::of(cold).minus(cold_baseline);
    report.add(Row::new(
        name,
        "1 round trip",
        "cold, p50",
        ms(cold.p50),
        "ms",
        Target::AtMost(8.0),
    ));

    let client = fixture.client::<Notes>();
    let mut echo = Echo::start(&fixture);
    calls(&client, WARM_UP, small).await;
    echoes(&mut echo, WARM_UP, &small_bytes).await;

    let small_baseline = Latency::of(echoes(&mut echo, SAMPLES, &small_bytes).await);
    let warm = Latency::of(calls(&client, SAMPLES, small).await).minus(small_baseline);
    report.add(Row::new(
        name,
        "1 round trip",
        "warm small, p50",
        us(warm.p50),
        "µs",
        Target::AtMost(50.0),
    ));
    report.add(Row::new(
        name,
        "1 round trip",
        "warm small, p99",
        us(warm.p99),
        "µs",
        Target::AtMost(60.0),
    ));

    let large_baseline = Latency::of(echoes(&mut echo, SAMPLES, &large_bytes).await);
    let warm_large = Latency::of(calls(&client, SAMPLES, large).await).minus(large_baseline);
    report.add(Row::new(
        name,
        "1 round trip",
        "warm large, p50",
        ms(warm_large.p50),
        "ms",
        Target::AtMost(2.5),
    ));
    client.close().await;
    cold_baseline
}

/// KPI 2: the client's heap, idle and per open stream, and the bridge's resident memory.
async fn memory(transport: Transport, report: &mut Report) {
    let name = transport.name();
    let fixture = Fixture::new(transport, Remote::Installed);

    let before = crate::HEAP.allocated();
    let client = fixture.client::<Notes>();
    calls(&client, WARM_UP, small).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let idle = crate::HEAP.allocated().saturating_sub(before);
    let resident = resident_kib(&fixture.bridge_pid());

    let before = crate::HEAP.allocated();
    let open: Vec<_> = (0..STREAMS)
        .map(|_| {
            let client = client.clone();
            tokio::spawn(async move { client.call(Call::Hang).await })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let per_stream = crate::HEAP.allocated().saturating_sub(before) / STREAMS;
    for call in open {
        call.abort();
    }
    client.close().await;

    report.add(
        Row::new(
            name,
            "2 memory",
            "client heap, idle",
            kib(idle),
            "KiB",
            Target::AtMost(64.0),
        )
        .gated(),
    );
    report.add(
        Row::new(
            name,
            "2 memory",
            "client heap, per open stream",
            kib(per_stream),
            "KiB",
            Target::AtMost(6.0),
        )
        .gated(),
    );
    report.add(Row::new(
        name,
        "2 memory",
        "bridge resident, idle",
        resident / 1024.0,
        "MiB",
        Target::AtMost(8.0),
    ));
}

/// KPI 3: events through one subscription, and getting a subscription back after a drop.
async fn subscriptions(transport: Transport, report: &mut Report, cold_baseline: Latency) {
    let name = transport.name();
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    calls(&client, WARM_UP, small).await;

    let mut runs = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        let started = Instant::now();
        let mut events = client.subscribe(Watch::Count(EVENTS)).unwrap();
        for _ in 0..EVENTS {
            match events.next().await {
                Some(Ok(Update::Event(_))) => {}
                other => panic!("expected an event, got {other:?}"),
            }
        }
        runs.push(started.elapsed());
    }
    // An absolute rate depends on the machine, so it is recorded, not gated: a share of `cat`'s raw bytes can't
    // measure a cost paid per event.
    report.add(Row::new(
        name,
        "3 subscriptions",
        "events per second",
        f64::from(EVENTS) / median(runs).as_secs_f64(),
        "events/s",
        Target::AtLeast(2_400_000.0),
    ));

    let mut resubscribe = Vec::with_capacity(RECONNECTS);
    for _ in 0..RECONNECTS {
        let mut events = client.subscribe(Watch::Forever).unwrap();
        assert_eq!(events.next().await, Some(Ok(Update::Event(0))));
        // The bridge dies, so the link is lost.
        fixture.kill_bridge();
        wait_for(&client, |state| matches!(state, State::Reconnecting { .. })).await;
        // From the retry, so the backoff's wait is outside it, to the first event after it: `Resubscribed` comes as
        // soon as the subscription is queued again, before the bridge has it.
        let started = Instant::now();
        client.retry();
        assert_eq!(events.next().await, Some(Ok(Update::Resubscribed)));
        assert_eq!(events.next().await, Some(Ok(Update::Event(0))));
        resubscribe.push(started.elapsed());
    }
    let resubscribe = Latency::of(resubscribe).minus(cold_baseline);
    report.add(Row::new(
        name,
        "3 subscriptions",
        "resubscribe, p50",
        ms(resubscribe.p50),
        "ms",
        Target::AtMost(8.0),
    ));
    client.close().await;
}

/// KPI 4: a bulk stream's throughput, and a small call while one runs.
async fn bulk(transport: Transport, report: &mut Report) {
    let name = transport.name();
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    let mut echo = Echo::start(&fixture);
    let mut route = RawRoute::start(&fixture);
    calls(&client, WARM_UP, small).await;
    route.stream(BULK).await;

    let mut corridor = Vec::with_capacity(RUNS);
    let mut baseline = Vec::with_capacity(RUNS);
    let mut cat = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        corridor.push(download(&client).await);
        baseline.push(route.stream(BULK).await);
        cat.push(echo.stream(BULK).await);
    }
    let corridor = median(corridor);
    let baseline = median(baseline);
    let cat = median(cat);
    // Three ways of moving the same bytes, then the two costs between them: the hop's (the relay and its socket,
    // which corridor's route has and `cat` doesn't) and the protocol's (all corridor adds on the same hop).
    for (what, time) in [
        ("cat, one process: throughput", cat),
        ("raw route, the hop: throughput", baseline),
        ("corridor: throughput", corridor),
    ] {
        report.add(Row::new(
            name,
            "4 bulk",
            what,
            mib(BULK) / time.as_secs_f64(),
            "MiB/s",
            Target::None,
        ));
    }
    report.add(Row::new(
        name,
        "4 bulk",
        "the hop: raw route, % of cat",
        100.0 * cat.as_secs_f64() / baseline.as_secs_f64(),
        "%",
        Target::None,
    ));
    // Recorded, not gated (ADR 0001): `cat`'s speed and the hop's cost depend on the machine and on which `cat` it
    // has, so this share moves from runner to runner with corridor unchanged. The protocol's share below is gated.
    report.add(Row::new(
        name,
        "4 bulk",
        "all of it: corridor, % of cat",
        100.0 * cat.as_secs_f64() / corridor.as_secs_f64(),
        "%",
        Target::AtLeast(70.0),
    ));
    report.add(
        Row::new(
            name,
            "4 bulk",
            "the protocol: corridor, % of raw route",
            100.0 * baseline.as_secs_f64() / corridor.as_secs_f64(),
            "%",
            Target::AtLeast(80.0),
        )
        .gated(),
    );

    let idle = Latency::of(calls(&client, SAMPLES, small).await);
    let stop = Arc::new(AtomicBool::new(false));
    let downloads = {
        let client = client.clone();
        let stop = Arc::clone(&stop);
        tokio::spawn(async move {
            while !stop.load(Ordering::SeqCst) {
                download(&client).await;
            }
        })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    let during = Latency::of(calls(&client, SAMPLES, small).await);
    stop.store(true, Ordering::SeqCst);
    downloads.await.unwrap();
    // The time to send one frame, at the baseline's rate.
    let frame = baseline.mul_f64(kib(FRAME) / kib(BULK));
    report.add(
        Row::new(
            name,
            "4 bulk",
            "call during a download, p99",
            ms(during.p99.saturating_sub(idle.p99)),
            "ms",
            Target::AtMost(0.5 + ms(frame)),
        )
        .gated(),
    );
    client.close().await;
}

/// Times `n` calls made one after another.
async fn calls(client: &Client<Notes>, n: usize, call: impl Fn() -> Call) -> Vec<Duration> {
    let mut samples = Vec::with_capacity(n);
    for _ in 0..n {
        let request = call();
        let started = Instant::now();
        client.call(request).await.unwrap();
        samples.push(started.elapsed());
    }
    samples
}

/// Times `n` round trips of `bytes` through `cat`.
async fn echoes(echo: &mut Echo, n: usize, bytes: &[u8]) -> Vec<Duration> {
    let mut samples = Vec::with_capacity(n);
    for _ in 0..n {
        samples.push(echo.round_trip(bytes).await);
    }
    samples
}

/// Times one bulk stream, read as it comes.
async fn download(client: &Client<Notes>) -> Duration {
    let started = Instant::now();
    let mut stream = client.bytes(Call::Fill(BULK)).unwrap();
    let mut buffer = vec![0; READ];
    let mut got = 0;
    loop {
        match stream.read(&mut buffer).await.unwrap() {
            0 => break,
            n => got += n,
        }
    }
    assert_eq!(got, BULK, "the stream ended early");
    started.elapsed()
}

/// The resident memory of the process `pid`, as `ps` reports it.
fn resident_kib(pid: &str) -> f64 {
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", pid])
        .output()
        .unwrap();
    String::from_utf8(output.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

fn kib(bytes: usize) -> f64 {
    f64::from(u32::try_from(bytes).unwrap_or(u32::MAX)) / 1024.0
}

fn mib(bytes: usize) -> f64 {
    f64::from(u32::try_from(bytes).unwrap_or(u32::MAX)) / 1024.0 / 1024.0
}
