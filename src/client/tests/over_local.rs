//! The client and the real host program together, over [`Local`]: the host program is this test binary, run again
//! as the process tests' `host_program`, installed where the start command looks for it.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::testing::TempDir;

/// A home folder with the test host program installed in it.
pub(super) fn home_with_host_program() -> TempDir {
    let home = TempDir::new("client");
    let folder = home.path().join(".local/share/notes/corridor");
    fs::create_dir_all(&folder).unwrap();
    let exe = std::env::current_exe().unwrap();
    let exe = exe.to_str().unwrap();
    assert!(!exe.contains('\''), "the test binary's path has a quote");
    let program = folder.join("notes-1.4.0");
    fs::write(
        &program,
        format!(
            "#!/bin/sh\nCORRIDOR_TEST_HOST=\"$1\" exec '{exe}' host::process::tests::host_program --exact --ignored --nocapture --test-threads=1\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    home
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
