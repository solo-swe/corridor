//! The client-host scenarios: a client, corridor's bridge and the app's endpoint together, each scenario run over
//! every transport this machine has (`Local`; with the `direct-ssh` feature, `DirectSsh` against the test server in
//! this process, `scenarios/direct_server.rs`; the SSH test job adds the container's `SystemSsh`). Written once,
//! against the public API and corridor's hidden hook that runs the bridge. Every scenario applies to every transport.
//!
//! This binary is also the scenarios' bridge and endpoint: started as `<binary> corridor`, it relays, loading library
//! endpoints with a loader of its own whose answer the library file's contents decide; as
//! `<binary> endpoint <socket> [app]`, it serves the suite's protocol with `corridor::remote::serve`; as
//! `<binary> fake-endpoint <where> <behavior>`, it is something that isn't corridor there. So it has its own
//! `main` rather than libtest's: `cargo test --test scenarios [filter]` runs the scenarios whose name contains
//! `filter`.
//!
//! The scenarios:
//!
//! - **Happy paths:** a call; 200 calls at once; a subscription with its events; a bytes stream of several windows; a
//!   first call pipelined behind the HELLO; `close` ending the bridge; a missing bridge installed from the build
//!   embedded for this machine; a bridge run from the install folder keeping the 3 most recently used versions.
//! - **Failures:** a handler error (`Remote`); the bridge killed mid-call (`LinkLost`) and mid-subscription
//!   (`Resubscribed`); an install folder that can't be made (`InstallFailed`); nothing listening at the endpoint yet (`EndpointUnavailable`, retried); the
//!   preamble behind a 60 KiB banner, and lost behind 70 KiB (`ProtocolViolation`); a call canceled by dropping it, the
//!   connection kept.
//! - **Limits:** a request of 4 MiB and one byte more (`TooLarge`); a reply of 4 MiB and one byte more; 64 open streams
//!   and the 65th waiting for a slot; a slow reader holding the bridge to one window; a call answered while a download
//!   runs.
//! - **Connection states:** connecting then connected; a lost link reconnecting after the first backoff; offline and
//!   back; failed, then retried once the user acted; closed for good.
//! - **A TCP endpoint** on the loopback address: a call, a subscription and a bytes stream; a port nobody listens on
//!   yet (`EndpointUnavailable`, retried).
//! - **A command endpoint**, a shell script run once per stream: each stream kind; a failing command (its error from
//!   stderr, or `command_failed`); output that isn't JSON (`bad_reply`, `bad_event`); a canceled stream sending the
//!   command `SIGTERM`, the connection kept; a command nobody installed (`EndpointUnavailable`).
//! - **Versions:** equal versions; an older client in the remote side's range and an older remote side in the
//!   client's, each side seeing the other's version (`HostInfo::app_version`, `Ctx::client_version`); a client too
//!   old and a remote side too old (`VersionMismatch`, naming the side to update); another wire at the endpoint
//!   (`Versions::Corridor`).
//! - **Wrong endpoints:** another app at a Unix socket, a TCP port and a library (`WrongApp`); a TCP server that writes
//!   first and one that waits for the client, noise on a Unix socket, a file that isn't a library, a library without
//!   the ABI's functions and one naming no app (`NotCorridor`); a library of another ABI (`VersionMismatch`,
//!   `Versions::Corridor`); and the right app's events of another type than the client's (`ProtocolViolation`). Each
//!   error says what to do. The right library, as a control.

#[cfg(unix)]
#[path = "scenarios/command.rs"]
mod command;
#[cfg(unix)]
#[path = "scenarios/failures.rs"]
mod failures;
#[cfg(unix)]
#[path = "scenarios/fixture.rs"]
mod fixture;
#[cfg(unix)]
#[path = "scenarios/happy.rs"]
mod happy;
#[cfg(unix)]
#[path = "scenarios/limits.rs"]
mod limits;
#[cfg(unix)]
#[path = "scenarios/protocol.rs"]
mod protocol;
#[cfg(unix)]
#[path = "scenarios/states.rs"]
mod states;
#[cfg(unix)]
#[path = "scenarios/tcp.rs"]
mod tcp;
#[cfg(unix)]
#[path = "scenarios/versions.rs"]
mod versions;
#[cfg(unix)]
#[path = "scenarios/wrong_endpoint.rs"]
mod wrong_endpoint;

use std::process::ExitCode;

#[cfg(unix)]
fn main() -> ExitCode {
    if let Some(code) = fixture::as_remote() {
        return code;
    }
    runner::run(scenarios())
}

/// `Local` needs a POSIX `sh`, and the SSH fixture a Linux container: nothing runs on Windows yet.
#[cfg(not(unix))]
fn main() -> ExitCode {
    println!("the scenarios need a POSIX sh: none run on this platform");
    ExitCode::SUCCESS
}

#[cfg(unix)]
macro_rules! scenarios {
    ($($module:ident :: $name:ident),* $(,)?) => {
        vec![$(
            runner::Scenario {
                name: concat!(stringify!($module), "::", stringify!($name)),
                run: |transport| Box::pin($module::$name(transport)),
            }
        ),*]
    };
}

#[cfg(unix)]
fn scenarios() -> Vec<runner::Scenario> {
    scenarios![
        happy::a_call,
        happy::many_concurrent_calls,
        happy::a_subscription_with_events,
        happy::a_bytes_stream_of_several_windows,
        happy::a_pipelined_first_call,
        happy::close_ends_the_bridge,
        happy::a_missing_bridge_installed_from_the_embedded_build,
        happy::an_installed_bridge_keeps_the_three_most_recently_used_versions,
        failures::a_handler_error,
        failures::a_bridge_killed_mid_call_and_mid_subscription,
        failures::an_install_folder_that_cant_be_made,
        failures::an_endpoint_that_isnt_listening_yet,
        failures::the_preamble_behind_a_banner,
        failures::the_preamble_lost_behind_too_much_noise,
        failures::a_call_canceled_by_dropping_it,
        limits::a_request_of_4_mib_and_one_byte_more,
        limits::a_reply_of_4_mib_and_one_byte_more,
        limits::sixty_four_open_streams_and_the_65th,
        limits::a_slow_reader_holds_back_a_bytes_stream,
        limits::a_call_answered_while_a_download_runs,
        states::connecting_then_connected,
        states::a_lost_link_reconnects_after_the_first_backoff,
        states::the_remote_side_stopping_is_told_apart_from_the_bridge,
        states::offline_and_back,
        states::failed_then_retried_once_the_user_acted,
        states::closed_is_offline_for_good,
        tcp::a_call_a_subscription_and_a_bytes_stream,
        tcp::a_port_nobody_listens_on_yet,
        command::each_stream_kind,
        command::a_failing_command,
        command::output_that_isnt_json,
        command::a_canceled_stream_terminates_the_command,
        command::a_command_nobody_installed,
        versions::equal_versions,
        versions::an_older_client_in_the_remote_sides_range,
        versions::an_older_remote_side_in_the_clients_range,
        versions::a_client_too_old,
        versions::a_remote_side_too_old,
        versions::another_wire_at_the_endpoint,
        wrong_endpoint::another_app_at_a_unix_socket,
        wrong_endpoint::another_app_at_a_tcp_port,
        wrong_endpoint::another_app_at_a_library,
        wrong_endpoint::a_library_endpoint_of_the_right_app,
        wrong_endpoint::a_tcp_server_that_writes_first,
        wrong_endpoint::a_tcp_server_that_waits_for_the_client,
        wrong_endpoint::noise_on_a_unix_socket,
        wrong_endpoint::a_file_that_isnt_a_library,
        wrong_endpoint::a_library_without_the_abis_functions,
        wrong_endpoint::a_library_naming_no_app,
        wrong_endpoint::a_library_of_another_abi,
        wrong_endpoint::an_event_that_doesnt_fit_its_type,
    ]
}

#[cfg(unix)]
mod runner {
    //! Runs each scenario over each transport, one at a time, each in a runtime and a thread of its own.

    use std::future::Future;
    use std::pin::Pin;
    use std::process::ExitCode;
    use std::time::{Duration, Instant};

    use crate::fixture::Transport;

    /// How long a scenario may take.
    const LIMIT: Duration = Duration::from_secs(60);

    pub struct Scenario {
        pub name: &'static str,
        pub run: fn(Transport) -> Pin<Box<dyn Future<Output = ()>>>,
    }

    pub fn run(scenarios: Vec<Scenario>) -> ExitCode {
        let filter: Option<String> = std::env::args().skip(1).find(|arg| !arg.starts_with('-'));
        let chosen: Vec<Scenario> = scenarios
            .into_iter()
            .filter(|s| filter.as_ref().is_none_or(|f| s.name.contains(f.as_str())))
            .collect();
        let transports = Transport::available();
        println!(
            "\nrunning {} scenarios over {} transport(s)",
            chosen.len(),
            transports.len()
        );
        let mut failed = Vec::new();
        let started = Instant::now();
        for scenario in &chosen {
            for &transport in &transports {
                let label = format!("{} [{}]", scenario.name, transport.name());
                let run = scenario.run;
                let began = Instant::now();
                let outcome = std::thread::spawn(move || {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap()
                        .block_on(async { tokio::time::timeout(LIMIT, run(transport)).await })
                })
                .join();
                let took = began.elapsed().as_secs_f64();
                match outcome {
                    Ok(Ok(())) => println!("scenario {label} ... ok ({took:.2}s)"),
                    Ok(Err(_)) => {
                        println!("scenario {label} ... FAILED over {LIMIT:?} ({took:.2}s)");
                        failed.push(label);
                    }
                    Err(_) => {
                        println!("scenario {label} ... FAILED ({took:.2}s)");
                        failed.push(label);
                    }
                }
            }
        }
        let runs = chosen.len() * transports.len();
        println!(
            "\nscenario result: {}. {} passed; {} failed; finished in {:.2}s\n",
            if failed.is_empty() { "ok" } else { "FAILED" },
            runs - failed.len(),
            failed.len(),
            started.elapsed().as_secs_f64()
        );
        if failed.is_empty() {
            ExitCode::SUCCESS
        } else {
            for label in failed {
                println!("    {label}");
            }
            ExitCode::FAILURE
        }
    }
}
