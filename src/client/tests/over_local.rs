//! The client, corridor's real bridge and an endpoint together, over [`Local`]: the bridge is this test binary, run
//! again as the process tests' `bridge`, installed where the start command looks for it; the endpoint is served in
//! this process, at the test protocol's `~/notes.sock`.

use std::borrow::Cow;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use super::*;
use crate::bridge::VERSION;
use crate::client::install::{Builds, Source, Sums};
use crate::testing::{TempDir, bridge_command, serve_endpoint};

/// The test bridge: a script that notes its process ID in `bridge.pid` beside the home's endpoint and runs this test
/// binary as the bridge. It answers `--version` itself, since the test harness prints its own lines.
fn bridge_script() -> String {
    format!(
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo {VERSION}; exit 0; fi\n\
         echo $$ > \"$HOME/bridge.pid\"\n{}\n",
        bridge_command("corridor")
    )
}

fn write_program(path: &Path) {
    fs::write(path, bridge_script()).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

/// Where the start command looks for the bridge in `home`.
pub(super) fn installed(home: &Path) -> std::path::PathBuf {
    home.join(format!(".local/share/corridor/bridge-{VERSION}"))
}

/// A home folder with the test bridge installed in it.
pub(super) fn home_with_bridge() -> TempDir {
    let home = TempDir::new("client");
    fs::create_dir_all(installed(home.path()).parent().unwrap()).unwrap();
    write_program(&installed(home.path()));
    home
}

/// Ends the bridge's process, as a crash would.
pub(super) fn kill_bridge(home: &Path) {
    let pid = fs::read_to_string(home.join("bridge.pid")).unwrap();
    let killed = std::process::Command::new("kill")
        .args(["-9", pid.trim()])
        .status()
        .unwrap();
    assert!(killed.success());
}

/// Every platform the tests may run on.
pub(super) const HERE: [&str; 3] = [
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
    "universal-apple-darwin",
];

/// A source of builds named `name`, with the test bridge for each of `targets`, as the embedded builds are.
pub(super) fn source(name: &'static str, targets: &[&str]) -> Source {
    Source::new(
        name,
        targets.iter().map(|target| {
            (
                (*target).to_owned(),
                Cow::Owned(bridge_script().into_bytes()),
            )
        }),
    )
}

/// The test bridge's sums, as a release compiles them in.
pub(super) fn sums() -> Sums {
    let script = bridge_script();
    Sums::of(HERE.map(|target| (target, script.as_bytes())))
}

fn connect_with_builds(home: &TempDir, builds: Builds) -> Client<Notes> {
    Builder::<Notes>::new(Target::local(home.path()))
        .builds(builds)
        .timing(quick())
        .connect()
        .unwrap()
}

#[tokio::test]
async fn a_missing_bridge_is_installed_from_the_embedded_builds_and_connected() {
    let home = TempDir::new("client");
    serve_endpoint(home.path());
    let builds = Builds::new(vec![source("the embedded builds", &HERE)], sums());
    let client = connect_with_builds(&home, builds);
    assert_eq!(
        client.call(Call::Echo("hi".into())).await,
        Ok("hi".into()),
        "a call made at once waits through the install"
    );
    assert!(matches!(*client.state().borrow(), State::Connected(_)));
    assert_eq!(
        fs::read_to_string(installed(home.path())).unwrap(),
        bridge_script()
    );
    client.close().await;
}

#[tokio::test]
async fn a_build_whose_sum_doesnt_match_the_compiled_in_one_fails_the_install() {
    let home = TempDir::new("client");
    let released = Sums::of(HERE.map(|target| (target, b"the released build".as_slice())));
    let client = connect_with_builds(
        &home,
        Builds::new(vec![source("the embedded builds", &HERE)], released),
    );
    let failed = wait_for(&client, |s| matches!(s, State::Failed(_))).await;
    assert!(
        matches!(&failed, State::Failed(Error::InstallFailed { reason })
            if reason.contains("doesn't match the sum compiled into the client")),
        "{failed:?}"
    );
    assert!(!installed(home.path()).exists());
}

#[tokio::test]
async fn a_source_without_a_build_for_the_remote_gives_way_to_the_next() {
    let home = TempDir::new("client");
    serve_endpoint(home.path());
    let builds = Builds::new(
        vec![
            source("the embedded builds", &["riscv64gc-unknown-linux-musl"]),
            source("the next source", &HERE),
        ],
        sums(),
    );
    let client = connect_with_builds(&home, builds);
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));
    client.close().await;
}

#[tokio::test]
async fn a_remote_without_a_build_for_it_is_unsupported() {
    let home = TempDir::new("client");
    let builds = Builds::new(
        vec![source(
            "the embedded builds",
            &["riscv64gc-unknown-linux-musl"],
        )],
        sums(),
    );
    let client = connect_with_builds(&home, builds);
    let failed = wait_for(&client, |s| matches!(s, State::Failed(_))).await;
    assert!(
        matches!(failed, State::Failed(Error::UnsupportedPlatform { .. })),
        "{failed:?}"
    );
}

pub(super) fn quick() -> Timing {
    Timing {
        first_backoff: Duration::from_millis(20),
        max_backoff: Duration::from_millis(100),
        ..Timing::default()
    }
}

/// A client with no builds to install, as a build of corridor from the repository is.
fn connect<P: Protocol>(home: &TempDir) -> Client<P> {
    Builder::<P>::new(Target::local(home.path()))
        .builds(Builds::new(Vec::new(), Sums::default()))
        .timing(quick())
        .connect()
        .unwrap()
}

pub(super) async fn wait_for<P: Protocol>(
    client: &Client<P>,
    wanted: impl Fn(&State) -> bool,
) -> State {
    let waiting = async { client.state().wait_for(wanted).await.unwrap().clone() };
    timeout(Duration::from_secs(20), waiting)
        .await
        .expect("the state didn't come")
}

#[tokio::test]
async fn calls_subscriptions_and_bytes_reach_the_endpoint_and_back() {
    let home = home_with_bridge();
    serve_endpoint(home.path());
    let client = connect::<Notes>(&home);
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));
    let State::Connected(host) = wait_for(&client, |s| matches!(s, State::Connected(_))).await
    else {
        unreachable!()
    };
    assert_eq!(
        (host.release.as_str(), host.home.as_str()),
        (VERSION, home.path().to_str().unwrap())
    );

    let error = client.call(Call::Fail).await.unwrap_err();
    assert_eq!(
        error,
        Error::Remote(RemoteError::new("nope", "it failed").retryable())
    );

    let mut changes = client.subscribe(Watch::Count(3)).unwrap();
    for n in 0..3 {
        assert_eq!(changes.next().await, Some(Ok(Update::Event(n))));
    }
    assert_eq!(changes.next().await, None);

    let len = 3 * WINDOW as usize + 7;
    let mut data = Vec::new();
    client
        .bytes(Call::Bytes(len))
        .unwrap()
        .read_to_end(&mut data)
        .await
        .unwrap();
    assert_eq!(data.len(), len);
    assert!(
        data.iter()
            .enumerate()
            .all(|(n, b)| usize::from(*b) == n % 251)
    );

    let started = Instant::now();
    client.close().await;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the bridge didn't exit"
    );
}

#[tokio::test]
async fn a_bridge_that_dies_loses_its_calls_and_resubscribes() {
    let home = home_with_bridge();
    serve_endpoint(home.path());
    let client = connect::<Notes>(&home);
    let mut changes = client.subscribe(Watch::Forever).unwrap();
    assert_eq!(changes.next().await, Some(Ok(Update::Event(0))));
    let hanging = client.call(Call::Hang);
    tokio::pin!(hanging);
    assert!(
        timeout(Duration::from_millis(50), &mut hanging)
            .await
            .is_err()
    );
    kill_bridge(home.path());
    assert_eq!(hanging.await, Err(Error::LinkLost));
    assert_eq!(changes.next().await, Some(Ok(Update::Resubscribed)));
    assert_eq!(changes.next().await, Some(Ok(Update::Event(0))));
    assert!(matches!(*client.state().borrow(), State::Connected(_)));
    assert_eq!(
        client.call(Call::Echo("back".into())).await,
        Ok("back".into())
    );
}

#[tokio::test]
async fn an_endpoint_nobody_listens_at_fails_calls_as_retryable_until_it_listens() {
    let home = home_with_bridge();
    let client = connect::<Notes>(&home);
    let error = client.call(Call::Echo("hi".into())).await.unwrap_err();
    assert!(
        matches!(&error, Error::EndpointUnavailable { reason } if reason.contains("~/notes.sock")),
        "{error:?}"
    );
    assert!(error.is_retryable());
    wait_for(&client, |s| matches!(s, State::Reconnecting { .. })).await;

    serve_endpoint(home.path());
    wait_for(&client, |s| matches!(s, State::Connected(_))).await;
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));
}

/// The test protocol at a later `VERSION`, which the endpoint doesn't speak.
struct NotesV4;

impl Protocol for NotesV4 {
    const NAME: &'static str = "notes";
    const VERSION: u32 = 4;
    const ENDPOINT: crate::Endpoint = crate::Endpoint::unix("~/notes.sock");
    type Call = Call;
    type Reply = String;
    type Subscribe = Watch;
    type Event = u32;
}

#[tokio::test]
async fn an_endpoint_outside_the_range_is_a_version_mismatch() {
    let home = home_with_bridge();
    serve_endpoint(home.path());
    let client = connect::<NotesV4>(&home);
    let failed = wait_for(&client, |s| matches!(s, State::Failed(_))).await;
    assert_eq!(
        failed,
        State::Failed(Error::VersionMismatch {
            versions: crate::Versions::App {
                client: 4,
                remote: 3
            },
            fix: crate::Fix::UpdateRemote,
        })
    );
}

#[tokio::test]
async fn a_missing_bridge_fails_as_not_installed() {
    let home = TempDir::new("client");
    let client = connect::<Notes>(&home);
    assert!(matches!(
        wait_for(&client, |s| matches!(s, State::Failed(_))).await,
        State::Failed(Error::InstallFailed { .. })
    ));
    assert!(matches!(
        client.call(Call::Echo("hi".into())).await,
        Err(Error::InstallFailed { .. })
    ));
}
