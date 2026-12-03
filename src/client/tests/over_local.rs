//! The client and the real host program together, over [`Local`]: the host program is this test binary, run again
//! as the process tests' `host_program`, installed where the start command looks for it.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::testing::TempDir;

/// The test host program: a script that runs this test binary as the process tests' `host_program`. It answers
/// `--version` itself, since the test harness prints its own lines.
fn host_script() -> String {
    let exe = std::env::current_exe().unwrap();
    let exe = exe.to_str().unwrap();
    assert!(!exe.contains('\''), "the test binary's path has a quote");
    format!(
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 1.4.0; exit 0; fi\n\
         CORRIDOR_TEST_HOST=\"$1\" exec '{exe}' host::process::tests::host_program --exact --ignored --nocapture --test-threads=1\n"
    )
}

fn write_program(path: &std::path::Path) {
    fs::write(path, host_script()).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

/// A home folder with the test host program installed in it.
pub(super) fn home_with_host_program() -> TempDir {
    let home = TempDir::new("client");
    let folder = home.path().join(".local/share/notes/corridor");
    fs::create_dir_all(&folder).unwrap();
    write_program(&folder.join("notes-1.4.0"));
    home
}

/// A folder of builds holding the test host program for every platform the tests may run on.
fn builds() -> TempDir {
    let dir = TempDir::new("builds");
    for target in [
        "x86_64-unknown-linux-musl",
        "aarch64-unknown-linux-musl",
        "universal-apple-darwin",
    ] {
        fs::write(dir.path().join(target), host_script()).unwrap();
    }
    dir
}

fn connect_with_program(home: &TempDir, program: HostProgram) -> Client<Notes> {
    Client::<Notes>::builder(Target::local(home.path()))
        .host_program(program)
        .timing(quick())
        .connect()
        .unwrap()
}

#[tokio::test]
async fn a_missing_host_program_is_installed_from_the_apps_builds_and_connected() {
    let home = TempDir::new("client");
    let builds = builds();
    let client = connect_with_program(&home, HostProgram::bundled(builds.path()));
    assert_eq!(
        client.call(Call::Echo("hi".into())).await,
        Ok("hi".into()),
        "a call made at once waits through the install"
    );
    assert!(matches!(*client.state().borrow(), State::Connected(_)));
    let installed = home.path().join(".local/share/notes/corridor/notes-1.4.0");
    assert_eq!(fs::read_to_string(installed).unwrap(), host_script());
    client.close().await;
}

#[tokio::test]
async fn a_remote_without_a_build_for_it_is_unsupported() {
    let home = TempDir::new("client");
    let empty = TempDir::new("builds");
    let client = connect_with_program(&home, HostProgram::bundled(empty.path()));
    let failed = wait_for(&client, |s| matches!(s, State::Failed(_))).await;
    assert!(
        matches!(failed, State::Failed(Error::UnsupportedPlatform { .. })),
        "{failed:?}"
    );
}

#[tokio::test]
async fn an_existing_host_program_is_started_where_it_is_and_nothing_is_installed() {
    let home = TempDir::new("client");
    let elsewhere = TempDir::new("existing");
    let program = elsewhere.path().join("notes-host");
    write_program(&program);
    let client = connect_with_program(&home, HostProgram::existing(program.to_str().unwrap()));
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));
    assert!(!home.path().join(".local").exists());
    client.close().await;
}

#[tokio::test]
async fn an_existing_host_program_that_isnt_there_fails_as_not_installed() {
    let home = TempDir::new("client");
    let client = connect_with_program(&home, HostProgram::existing("corridor-test-no-such-host"));
    let failed = wait_for(&client, |s| matches!(s, State::Failed(_))).await;
    assert_eq!(
        failed,
        State::Failed(Error::InstallFailed {
            reason: "the host program corridor-test-no-such-host isn't on the remote".into()
        })
    );
}

#[tokio::test]
async fn an_existing_host_program_that_cant_be_started_as_it_is_is_refused() {
    let home = TempDir::new("client");
    let error = Client::<Notes>::builder(Target::local(home.path()))
        .host_program(HostProgram::existing("notes; rm -rf ~"))
        .connect()
        .unwrap_err();
    assert!(matches!(error, Error::InstallFailed { .. }), "{error:?}");
}

pub(super) fn quick() -> Timing {
    Timing {
        first_backoff: Duration::from_millis(20),
        max_backoff: Duration::from_millis(100),
        ..Timing::default()
    }
}

fn connect<P: Protocol>(home: &TempDir) -> Client<P> {
    Client::<P>::builder(Target::local(home.path()))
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
async fn calls_subscriptions_and_bytes_reach_the_host_program_and_back() {
    let home = home_with_host_program();
    let client = connect::<Notes>(&home);
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));
    let State::Connected(host) = wait_for(&client, |s| matches!(s, State::Connected(_))).await
    else {
        unreachable!()
    };
    assert_eq!(
        (host.release.as_str(), host.home.as_str()),
        ("1.4.0", home.path().to_str().unwrap())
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
        "the host program didn't exit"
    );
}

#[tokio::test]
async fn a_host_program_that_dies_loses_its_calls_and_resubscribes() {
    let home = home_with_host_program();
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
    assert_eq!(client.call(Call::Exit).await, Err(Error::LinkLost));
    assert_eq!(hanging.await, Err(Error::LinkLost));
    assert_eq!(changes.next().await, Some(Ok(Update::Resubscribed)));
    assert_eq!(changes.next().await, Some(Ok(Update::Event(0))));
    assert!(matches!(*client.state().borrow(), State::Connected(_)));
    assert_eq!(
        client.call(Call::Echo("back".into())).await,
        Ok("back".into())
    );
}

/// The test protocol at a later `VERSION`, which the installed host program doesn't speak.
struct NotesV4;

impl Protocol for NotesV4 {
    const NAME: &'static str = "notes";
    const VERSION: u32 = 4;
    const RELEASE: &'static str = "1.4.0";
    type Call = Call;
    type Reply = String;
    type Subscribe = Watch;
    type Event = u32;
}

#[tokio::test]
async fn a_host_program_of_another_version_is_a_protocol_mismatch() {
    let home = home_with_host_program();
    let client = connect::<NotesV4>(&home);
    let failed = wait_for(&client, |s| matches!(s, State::Failed(_))).await;
    assert_eq!(
        failed,
        State::Failed(Error::mismatch(
            "the host program speaks wire 1 with notes 3; this client speaks wire 1 with notes 4"
        ))
    );
}

#[tokio::test]
async fn a_missing_host_program_fails_as_not_installed() {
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
