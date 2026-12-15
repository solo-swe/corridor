//! The client over the direct transport (the design's §4.5 and §10), against the test server: `russh`'s server half
//! in this process, which runs the start command through `sh -c` in a home with the test bridge installed, as the
//! `Local` tests do.

use std::fs;

use russh::keys::{HashAlg, PrivateKey};

use super::over_local::{
    HERE, home_with_bridge, installed, kill_bridge, quick, source, sums, wait_for,
};
use super::*;
use crate::client::install::Builds;
use crate::testing::{TempDir, serve_endpoint};
use crate::transport::direct::{DirectTiming, SshKey};

#[path = "../../../tests/scenarios/direct_server.rs"]
#[allow(
    dead_code,
    reason = "the server's switches that these tests don't turn"
)]
mod direct_server;

use direct_server::{DirectServer, Method, Settings, host_key};

/// The test server, the home it runs commands in, and the app's folder for corridor's known-hosts file.
struct Setup {
    server: DirectServer,
    home: TempDir,
    folder: TempDir,
}

impl Setup {
    /// A server over a home with the test bridge installed, and the endpoint served there.
    async fn new(settings: Settings) -> Self {
        Self::with_home(home_with_bridge(), settings).await
    }

    async fn with_home(home: TempDir, settings: Settings) -> Self {
        serve_endpoint(home.path());
        let server = DirectServer::start(home.path(), settings).await;
        Self {
            server,
            home,
            folder: TempDir::new("direct-folder"),
        }
    }

    /// A direct target for the server, as user `ana`.
    fn target(&self) -> DirectTarget {
        Target::direct("127.0.0.1", "ana", self.folder.path()).port(self.server.port())
    }

    /// The target with the server's host key written to corridor's known-hosts file first.
    fn trusted_target(&self) -> DirectTarget {
        let key = self.server.settings().host_key.clone();
        self.target().host_key(fingerprint(&key))
    }

    fn known_hosts(&self) -> PathBuf {
        self.folder.path().join("corridor").join("known_hosts")
    }

    fn attempts(&self) -> Vec<Method> {
        self.server
            .log()
            .attempts
            .into_iter()
            .map(|(_, method)| method)
            .collect()
    }
}

/// A client for `target` with no builds to install, as a build of corridor from the repository is.
fn connect(target: DirectTarget) -> Client<Notes> {
    connect_with(target, Builds::new(Vec::new(), install::Sums::default()))
}

/// A client for `target`, on short timings, with a keep-alive every 200 ms.
fn connect_with(target: DirectTarget, builds: Builds) -> Client<Notes> {
    Builder::<Notes>::new(target.into())
        .builds(builds)
        .timing(quick())
        .direct_timing(DirectTiming {
            keepalive: Duration::from_millis(200),
            keepalive_max: 3,
            connect: Duration::from_secs(5),
        })
        .connect()
        .unwrap()
}

fn fingerprint(key: &PrivateKey) -> String {
    key.public_key().fingerprint(HashAlg::Sha256).to_string()
}

/// The server's settings, offering `offers`.
fn offering(offers: &[Method]) -> Settings {
    Settings {
        offers: offers.to_vec(),
        ..Settings::new()
    }
}

async fn failed(client: &Client<Notes>) -> Error {
    match wait_for(client, |s| matches!(s, State::Failed(_))).await {
        State::Failed(error) => error,
        _ => unreachable!(),
    }
}

async fn connected(client: &Client<Notes>) {
    wait_for(client, |s| matches!(s, State::Connected(_))).await;
}

// The host key.

#[tokio::test]
async fn an_unknown_host_key_gives_its_fingerprint_and_is_written_only_once_confirmed() {
    let setup = Setup::new(offering(&[Method::None])).await;
    let expected = fingerprint(&setup.server.settings().host_key);
    let client = connect(setup.target());
    assert_eq!(
        failed(&client).await,
        Error::HostKeyUnknown {
            fingerprint: expected.clone()
        }
    );
    assert!(!setup.known_hosts().exists());
    assert!(
        setup.attempts().is_empty(),
        "a login was tried before the host key was trusted"
    );
    assert_eq!(
        client
            .trust_host_key("SHA256:another")
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    assert!(!setup.known_hosts().exists());

    client.trust_host_key(&expected).await.unwrap();
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));
    let written = fs::read_to_string(setup.known_hosts()).unwrap();
    let key_line = setup
        .server
        .settings()
        .host_key
        .public_key()
        .to_openssh()
        .unwrap();
    assert_eq!(
        written,
        format!("[127.0.0.1]:{} {key_line}\n", setup.server.port())
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(setup.known_hosts())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    client.close().await;

    let again = connect(setup.target());
    connected(&again).await;
    assert_eq!(
        fs::read_to_string(setup.known_hosts()).unwrap(),
        written,
        "a known key is written once"
    );
    again.close().await;
}

#[tokio::test]
async fn a_changed_host_key_is_a_hard_stop() {
    let setup = Setup::new(offering(&[Method::None])).await;
    let client = connect(setup.trusted_target());
    connected(&client).await;
    client.close().await;

    let changed = host_key();
    setup.server.settings().host_key = changed.clone();
    let client = connect(setup.target());
    assert_eq!(failed(&client).await, Error::HostKeyChanged);
    assert_eq!(
        client
            .trust_host_key(&fingerprint(&changed))
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput,
        "a changed key can't be trusted"
    );
    assert_eq!(
        fs::read_to_string(setup.known_hosts())
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[tokio::test]
async fn a_fingerprint_pinned_in_advance_is_written_when_it_matches_and_stops_when_it_doesnt() {
    let setup = Setup::new(offering(&[Method::None])).await;
    let client = connect(setup.target().host_key("SHA256:not-the-servers"));
    assert_eq!(failed(&client).await, Error::HostKeyChanged);
    assert!(!setup.known_hosts().exists());

    let client = connect(setup.trusted_target());
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));
    assert_eq!(
        fs::read_to_string(setup.known_hosts())
            .unwrap()
            .lines()
            .count(),
        1
    );
    client.close().await;
}

// Logging in.

#[tokio::test]
async fn none_is_taken_with_no_key_or_password_tried() {
    let setup = Setup::new(offering(&[
        Method::None,
        Method::PublicKey,
        Method::Password,
    ]))
    .await;
    let target = setup
        .trusted_target()
        .key(SshKey::generate().unwrap())
        .password("secret");
    let client = connect(target);
    connected(&client).await;
    assert_eq!(setup.attempts(), [Method::None]);
    client.close().await;
}

#[tokio::test]
async fn none_refused_lets_the_key_log_in() {
    let key = SshKey::generate().unwrap();
    let settings = Settings {
        key: Some(key.private_key().public_key().clone()),
        ..offering(&[Method::PublicKey, Method::Password])
    };
    let setup = Setup::new(settings).await;
    let client = connect(setup.trusted_target().key(key).password("secret"));
    connected(&client).await;
    assert_eq!(setup.attempts(), [Method::None, Method::PublicKey]);
    client.close().await;
}

#[tokio::test]
async fn a_key_refused_gives_way_to_the_password() {
    let settings = Settings {
        key: Some(
            SshKey::generate()
                .unwrap()
                .private_key()
                .public_key()
                .clone(),
        ),
        password: Some("secret".into()),
        ..offering(&[Method::PublicKey, Method::Password])
    };
    let setup = Setup::new(settings).await;
    let target = setup
        .trusted_target()
        .key(SshKey::generate().unwrap())
        .password("secret");
    let client = connect(target);
    connected(&client).await;
    assert_eq!(
        setup.attempts(),
        [Method::None, Method::PublicKey, Method::Password]
    );
    client.close().await;
}

#[tokio::test]
async fn a_password_only_server_with_no_password_given_fails_naming_its_methods() {
    let setup = Setup::new(Settings {
        password: Some("secret".into()),
        ..offering(&[Method::Password])
    })
    .await;
    let client = connect(setup.trusted_target().key(SshKey::generate().unwrap()));
    assert_eq!(
        failed(&client).await,
        Error::AuthFailed {
            reason: "the server takes password".into()
        }
    );
    assert_eq!(
        setup.attempts(),
        [Method::None],
        "the key went to a server that doesn't take one"
    );
}

#[tokio::test]
async fn a_key_the_server_doesnt_know_fails_naming_its_methods() {
    let setup = Setup::new(Settings {
        key: Some(
            SshKey::generate()
                .unwrap()
                .private_key()
                .public_key()
                .clone(),
        ),
        ..offering(&[Method::PublicKey])
    })
    .await;
    let client = connect(setup.trusted_target().key(SshKey::generate().unwrap()));
    assert_eq!(
        failed(&client).await,
        Error::AuthFailed {
            reason: "the server takes publickey".into()
        }
    );
    assert_eq!(setup.attempts(), [Method::None, Method::PublicKey]);
}

#[tokio::test]
async fn a_wrong_password_fails_and_retry_tries_again() {
    let setup = Setup::new(Settings {
        password: Some("secret".into()),
        ..offering(&[Method::Password])
    })
    .await;
    let client = connect(setup.trusted_target().password("wrong"));
    assert_eq!(
        failed(&client).await,
        Error::AuthFailed {
            reason: "the server takes password".into()
        }
    );
    setup.server.settings().password = Some("wrong".into());
    client.retry();
    connected(&client).await;
    client.close().await;
}

// Approval.

#[tokio::test]
async fn an_approval_url_in_the_banner_waits_for_the_user_then_connects() {
    let setup = Setup::new(Settings {
        banner: Some("To approve, visit https://login.example.com/a/1.\n".into()),
        holds_command: true,
        ..offering(&[Method::None])
    })
    .await;
    let client = connect(setup.trusted_target());
    assert_eq!(
        wait_for(&client, |s| matches!(s, State::AwaitingApproval { .. })).await,
        State::AwaitingApproval {
            url: "https://login.example.com/a/1".into()
        }
    );
    setup.server.release();
    connected(&client).await;
    client.close().await;
}

#[tokio::test]
async fn a_login_held_for_approval_past_the_silence_deadline_still_connects() {
    let setup = Setup::new(Settings {
        banner: Some("To approve, visit https://login.example.com/a/4\n".into()),
        holds_command: true,
        ..offering(&[Method::None])
    })
    .await;
    let ping_after = Duration::from_millis(200);
    let client = Builder::<Notes>::new(setup.trusted_target().into())
        .builds(Builds::new(Vec::new(), install::Sums::default()))
        .timing(Timing {
            ping_after,
            ..quick()
        })
        .connect()
        .unwrap();
    wait_for(&client, |s| matches!(s, State::AwaitingApproval { .. })).await;
    // Held for many times the deadline a silent link is given up after.
    tokio::time::sleep(ping_after * 10).await;
    assert!(matches!(
        *client.state().borrow(),
        State::AwaitingApproval { .. }
    ));
    setup.server.release();
    connected(&client).await;
    client.close().await;
}

#[tokio::test]
async fn an_approval_url_on_stderr_before_the_hello_waits_for_the_user_then_connects() {
    let setup = Setup::new(Settings {
        stderr: Some("Approve this sign-in: https://login.example.com/a/2\n".into()),
        holds_command: true,
        ..offering(&[Method::None])
    })
    .await;
    let client = connect(setup.trusted_target());
    assert_eq!(
        wait_for(&client, |s| matches!(s, State::AwaitingApproval { .. })).await,
        State::AwaitingApproval {
            url: "https://login.example.com/a/2".into()
        }
    );
    setup.server.release();
    connected(&client).await;
    client.close().await;
}

#[tokio::test]
async fn a_url_of_another_scheme_is_no_approval() {
    let setup = Setup::new(Settings {
        stderr: Some("Approve this sign-in: http://login.example.com/a/3\n".into()),
        holds_command: true,
        ..offering(&[Method::None])
    })
    .await;
    let client = connect(setup.trusted_target());
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(*client.state().borrow(), State::Connecting);
    setup.server.release();
    connected(&client).await;
    client.close().await;
}

// The session.

#[tokio::test]
async fn the_install_runs_its_commands_on_the_start_commands_session() {
    let home = TempDir::new("direct-home");
    let setup = Setup::with_home(home, offering(&[Method::None])).await;
    let builds = Builds::new(vec![source("the embedded builds", &HERE)], sums());
    let client = connect_with(setup.trusted_target(), builds);
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));
    assert!(installed(setup.home.path()).exists());
    let log = setup.server.log();
    assert_eq!(log.connections, 1, "{:?}", log.commands);
    assert!(log.commands.len() >= 3, "{:?}", log.commands);
    assert_eq!(setup.attempts(), [Method::None], "one login for it all");
    client.close().await;
}

#[tokio::test]
async fn a_server_that_stops_answering_is_ended_by_the_keep_alives_and_reconnected() {
    let setup = Setup::new(offering(&[Method::None])).await;
    let client = connect(setup.trusted_target());
    connected(&client).await;
    setup.server.silence();
    let State::Reconnecting { why, .. } =
        wait_for(&client, |s| matches!(s, State::Reconnecting { .. })).await
    else {
        unreachable!()
    };
    assert_eq!(
        why,
        LinkLoss::Network("the connection to 127.0.0.1 was lost".into())
    );
    connected(&client).await;
    assert_eq!(
        client.call(Call::Echo("back".into())).await,
        Ok("back".into())
    );
    assert_eq!(setup.server.log().connections, 2);
    client.close().await;
}

#[tokio::test]
async fn a_bridge_that_dies_on_a_live_session_ended_and_wasnt_lost() {
    let setup = Setup::new(offering(&[Method::None])).await;
    let client = connect(setup.trusted_target());
    connected(&client).await;
    kill_bridge(setup.home.path());
    let State::Reconnecting { why, .. } =
        wait_for(&client, |s| matches!(s, State::Reconnecting { .. })).await
    else {
        unreachable!()
    };
    assert!(
        matches!(&why, LinkLoss::BridgeEnded { why, .. } if why.starts_with("the bridge ended")),
        "{why:?}"
    );
    connected(&client).await;
    client.close().await;
}

#[tokio::test]
async fn nothing_but_exec_channels_is_asked_for() {
    let setup = Setup::new(offering(&[Method::None])).await;
    let client = connect(setup.trusted_target());
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));
    client.close().await;
    let log = setup.server.log();
    assert_eq!(log.refused, Vec::<&str>::new());
    assert_eq!(log.commands.len(), 1);
}

#[tokio::test]
async fn a_host_that_isnt_there_is_retried() {
    let setup = Setup::new(offering(&[Method::None])).await;
    let port = setup.server.port();
    drop(setup.server);
    let client = Builder::<Notes>::new(
        Target::direct("127.0.0.1", "ana", setup.folder.path())
            .port(port)
            .into(),
    )
    .timing(quick())
    .connect()
    .unwrap();
    let State::Reconnecting { why, .. } = wait_for(&client, |s| {
        matches!(s, State::Reconnecting { attempt: 2, .. })
    })
    .await
    else {
        unreachable!()
    };
    assert!(
        matches!(&why, LinkLoss::Network(why) if why.to_lowercase().contains("refused")),
        "{why:?}"
    );
}

#[tokio::test]
async fn a_host_or_user_that_could_be_an_option_is_refused() {
    let folder = TempDir::new("direct-folder");
    for (host, user) in [
        ("-oProxyCommand=x", "ana"),
        ("studio", "-l root"),
        ("", "ana"),
    ] {
        let refused = Client::<Notes>::connect(Target::direct(host, user, folder.path()));
        assert!(
            matches!(refused, Err(Error::InvalidTarget { .. })),
            "{host:?} {user:?}"
        );
    }
}
