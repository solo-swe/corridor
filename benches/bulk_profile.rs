//! Where a bulk stream's time goes (COR-19): a 1 GiB bytes stream through corridor, and the same bytes over the same
//! route raw (a relay started as the bridge is, to a source at an endpoint socket), each with the CPU time every
//! process on the route spent, as a share of the wall time. A stage at 100% is the bottleneck; a route where none is
//! near it is waiting, not working. `cargo bench --bench bulk_profile`; not part of CI.
//!
//! This binary is also the bridge, the endpoint, the relay and the source it measures.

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
    if let Some(code) = fixture::as_remote() {
        return code;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for transport in fixture::Transport::benchmarked() {
        runtime.block_on(profile::run(transport));
    }
    ExitCode::SUCCESS
}

#[cfg(not(unix))]
fn main() -> ExitCode {
    println!("the benchmarks need a POSIX sh: none run on this platform");
    ExitCode::SUCCESS
}

#[cfg(unix)]
mod profile {
    use std::time::{Duration, Instant};

    use corridor::Client;
    use tokio::io::AsyncReadExt;

    use crate::echo::RawRoute;
    use crate::fixture::{Fixture, Remote, Transport};
    use crate::protocol::{Call, Notes};

    /// Each run's bytes, in GiB and in bytes.
    const GIB: u32 = 1;
    const TOTAL: usize = (GIB as usize) << 30;
    const RUNS: usize = 15;

    pub async fn run(transport: Transport) {
        let fixture = Fixture::new(transport, Remote::Installed);
        let client = fixture.client::<Notes>();
        client.call(Call::Echo("warm".into())).await.unwrap();
        let mut route = RawRoute::start(&fixture);
        route.stream(64 * 1024 * 1024).await;

        let bridge = fixture.bridge_pid().parse::<u32>().unwrap();
        let pids = fixture.endpoint_pids();
        let (endpoint, source) = (pids[0], pids[1]);
        let relay = relay_pid(source);
        let me = std::process::id();

        println!(
            "{} — {} GiB per run, {RUNS} runs",
            transport.name(),
            TOTAL >> 30
        );
        // The two alternate, run by run, so that both see the same load on the machine; each pair's ratio is what
        // counts, since a busy machine moves both by as much as the gap between them.
        let mut corridor =
            Measured::new(&[("client", me), ("bridge", bridge), ("endpoint", endpoint)]);
        let mut raw = Measured::new(&[("client", me), ("relay", relay), ("source", source)]);
        let mut shares = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            let ours = corridor.run(download(&client)).await;
            let theirs = raw.run(route.stream(TOTAL)).await;
            shares.push(theirs.as_secs_f64() / ours.as_secs_f64());
        }
        report("corridor", &corridor);
        report("raw route", &raw);
        shares.sort_by(f64::total_cmp);
        let shown: Vec<_> = shares
            .iter()
            .map(|share| format!("{:.0}%", 100.0 * share))
            .collect();
        println!(
            "corridor's share of the raw route, run by run: median {:.1}% ({})",
            100.0 * shares[shares.len() / 2],
            shown.join(", ")
        );
        client.close().await;
    }

    struct Measured {
        processes: Vec<(&'static str, u32)>,
        walls: Vec<Duration>,
        /// Each process's CPU time over the runs.
        cpu: Vec<Duration>,
    }

    impl Measured {
        fn new(processes: &[(&'static str, u32)]) -> Self {
            Self {
                processes: processes.to_vec(),
                walls: Vec::new(),
                cpu: vec![Duration::ZERO; processes.len()],
            }
        }

        /// Runs `transfer`, adding its wall time and each process's CPU time to the totals; returns its wall time.
        async fn run(&mut self, transfer: impl Future<Output = Duration>) -> Duration {
            let before: Vec<_> = self.processes.iter().map(|(_, pid)| cpu(*pid)).collect();
            let wall = transfer.await;
            for ((total, (_, pid)), before) in self.cpu.iter_mut().zip(&self.processes).zip(before)
            {
                *total += cpu(*pid).saturating_sub(before);
            }
            self.walls.push(wall);
            wall
        }

        fn median(&self) -> Duration {
            let mut walls = self.walls.clone();
            walls.sort();
            walls[walls.len() / 2]
        }

        /// Each process's CPU time as a share of the wall time.
        fn busy(&self) -> impl Iterator<Item = (&'static str, f64)> {
            let wall: Duration = self.walls.iter().sum();
            self.processes
                .iter()
                .zip(&self.cpu)
                .map(move |((name, _), cpu)| (*name, cpu.as_secs_f64() / wall.as_secs_f64()))
        }
    }

    fn report(name: &str, measured: &Measured) {
        let gib = f64::from(GIB) / measured.median().as_secs_f64();
        let busy: Vec<_> = measured
            .busy()
            .map(|(process, share)| format!("{process} {:.0}%", 100.0 * share))
            .collect();
        let runs = f64::from(u32::try_from(measured.walls.len()).unwrap_or(u32::MAX));
        let per_gib = measured.cpu.iter().sum::<Duration>().as_secs_f64() / runs / f64::from(GIB);
        println!(
            "  {name:<10} {gib:5.2} GiB/s   {per_gib:.2} CPU-s per GiB   CPU, of the wall time: {}",
            busy.join(", ")
        );
    }

    async fn download(client: &Client<Notes>) -> Duration {
        let started = Instant::now();
        let mut stream = client.bytes(Call::Fill(TOTAL)).unwrap();
        let mut buffer = vec![0; crate::echo::READ];
        while stream.read(&mut buffer).await.unwrap() > 0 {}
        started.elapsed()
    }

    /// A process's CPU time so far, user and system, as `ps` gives it.
    fn cpu(pid: u32) -> Duration {
        let out = std::process::Command::new("ps")
            .args(["-o", "time=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        // [[dd-]hh:]mm:ss.cc
        let mut seconds = 0.0;
        for part in text.trim().rsplit('-').next().unwrap().split(':') {
            seconds = seconds * 60.0 + part.parse::<f64>().unwrap();
        }
        Duration::from_secs_f64(seconds)
    }

    /// The raw relay: the newest process running this binary as `raw-relay`.
    fn relay_pid(source: u32) -> u32 {
        let out = std::process::Command::new("pgrep")
            .args(["-n", "-f", "raw-relay"])
            .output()
            .unwrap();
        let pid = String::from_utf8(out.stdout)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_ne!(pid, source);
        pid
    }
}
