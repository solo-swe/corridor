//! Real SSH (the design's §10): `SystemSsh` against OpenSSH's `sshd` in the SSH test job's container, which
//! `tests/sshd/start.sh` starts, and with `direct-ssh` the same cases over `DirectSsh` (the module `direct`). They run only where `CORRIDOR_TEST_SSH` names that script's folder (CI's SSH job on
//! Linux); elsewhere each test returns at once.
//!
//! The container's user is this one, with its home in that folder: each test empties it, so the bridge is installed
//! over `ssh` every time, and serves its endpoint there from this process. The hosts come from `~/.ssh/config`:
//! `corridor-test` with its key in `~/.ssh/known_hosts`, `corridor-test-new` (the same server under a name with no
//! known key) and `corridor-test-password` (an account that takes only a password). Each test's app has a name of its
//! own, so a known-hosts file of its own (`$XDG_CONFIG_HOME/<name>/corridor/known_hosts`).

#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::time::Duration;

use corridor::remote::{Ctx, Handle};
use corridor::{Client, Endpoint, Error, Protocol, RemoteError, State, Target};
use tokio::sync::Mutex;

/// How long a test waits for a state.
const LIMIT: Duration = Duration::from_secs(60);

/// The tests share the container and its user's home: one at a time.
static SSHD: Mutex<()> = Mutex::const_new(());

/// The test sshd's folder, if it runs.
fn sshd() -> Option<PathBuf> {
    let folder = std::env::var_os("CORRIDOR_TEST_SSH").map(PathBuf::from);
    if folder.is_none() {
        eprintln!("no test sshd (CORRIDOR_TEST_SSH): skipped");
    }
    folder
}

/// An app of its own for each test: the same echo protocol under `$name`.
macro_rules! app {
    ($type:ident, $name:literal) => {
        struct $type;

        impl Protocol for $type {
            const NAME: &'static str = $name;
            const VERSION: u32 = 1;
            const ENDPOINT: Endpoint = Endpoint::unix("~/echo.sock");
            type Call = String;
            type Reply = String;
            type Subscribe = ();
            type Event = ();
        }
    };
}

struct Echo;

impl<P: Protocol<Call = String, Reply = String>> Handle<P> for Echo {
    fn call(
        &self,
        call: String,
        _ctx: &Ctx,
    ) -> impl Future<Output = Result<String, RemoteError>> + Send {
        std::future::ready(Ok(call))
    }
}

/// The user's home in the container, emptied, with `P`'s endpoint listening in it (on the test's runtime).
fn fresh_home<P: Protocol<Call = String, Reply = String>>(folder: &Path) -> PathBuf {
    let home = folder.join("home");
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let listener = tokio::net::UnixListener::bind(home.join("echo.sock")).unwrap();
    tokio::spawn(corridor::remote::serve::<P, _>(listener, Echo));
    home
}

/// Where corridor keeps `app`'s host keys: its default, as the client finds it.
fn known_hosts(app: &str) -> PathBuf {
    let config = std::env::var_os("XDG_CONFIG_HOME").map_or_else(
        || PathBuf::from(std::env::var_os("HOME").unwrap()).join(".config"),
        PathBuf::from,
    );
    config.join(app).join("corridor").join("known_hosts")
}

/// The sshd's host key's fingerprint, as `ssh-keygen -l` prints it.
fn host_fingerprint(folder: &Path) -> String {
    fingerprint(&folder.join("keys/host_ed25519.pub"))
}

/// The fingerprint of the public key in `file`, as `ssh-keygen -l` prints it.
fn fingerprint(file: &Path) -> String {
    let listed = std::process::Command::new("ssh-keygen")
        .arg("-lf")
        .arg(file)
        .output()
        .unwrap();
    String::from_utf8(listed.stdout)
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .to_owned()
}

async fn wait_for<P: Protocol>(client: &Client<P>, wanted: impl Fn(&State) -> bool) -> State {
    let mut state = client.state();
    let waiting = async { state.wait_for(wanted).await.unwrap().clone() };
    tokio::time::timeout(LIMIT, waiting)
        .await
        .unwrap_or_else(|_| {
            panic!(
                "the state didn't come; it is {:?}",
                *client.state().borrow()
            )
        })
}

/// Stops the test sshd, ending its sessions, or starts it again. CI's job does it with `docker`. Where
/// `CORRIDOR_TEST_SSHD_STOP` names a file, the test makes that file to stop the sshd, and removes it to start the
/// sshd again: the sshd's container watches the file (`tests/compose/`, whose client has no `docker`).
async fn sshd_running(running: bool) {
    let Some(flag) = std::env::var_os("CORRIDOR_TEST_SSHD_STOP") else {
        let args: &[&str] = if running {
            &["start", "corridor-sshd"]
        } else {
            &["stop", "--time", "1", "corridor-sshd"]
        };
        let status = std::process::Command::new("docker")
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "docker {args:?}: {status}");
        return;
    };
    if running {
        std::fs::remove_file(&flag).unwrap();
    } else {
        std::fs::write(&flag, b"").unwrap();
    }
    let answers = || std::net::TcpStream::connect(("127.0.0.1", 2222)).is_ok();
    let changed = tokio::time::timeout(LIMIT, async {
        while answers() != running {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    assert!(changed.is_ok(), "the sshd never became running: {running}");
}

#[tokio::test]
async fn an_unknown_key_gives_its_fingerprint_and_a_confirmed_one_connects() {
    app!(Unknown, "ssh-unknown");
    let Some(folder) = sshd() else { return };
    let _sshd = SSHD.lock().await;
    fresh_home::<Unknown>(&folder);
    let _ = std::fs::remove_file(known_hosts(Unknown::NAME));

    let client = Client::<Unknown>::connect(Target::ssh("corridor-test-new")).unwrap();
    let State::Failed(Error::HostKeyUnknown { fingerprint }) =
        wait_for(&client, |s| matches!(s, State::Failed(_))).await
    else {
        panic!("{:?}", *client.state().borrow());
    };
    assert_eq!(fingerprint, host_fingerprint(&folder));

    client.trust_host_key(&fingerprint).await.unwrap();
    wait_for(&client, |s| matches!(s, State::Connected(_))).await;
    assert_eq!(client.call("hi".into()).await, Ok("hi".into()));
    // The server's key, pinned in the app's own file, under the name as `ssh` writes it (hashed, by Ubuntu's default).
    let pinned = std::fs::read_to_string(known_hosts(Unknown::NAME)).unwrap();
    let key = std::fs::read_to_string(folder.join("keys/host_ed25519.pub")).unwrap();
    let key: Vec<&str> = key.split_whitespace().take(2).collect();
    assert!(
        pinned.lines().count() == 1 && pinned.contains(&key.join(" ")),
        "{pinned}"
    );
}

#[tokio::test]
async fn the_bridge_is_installed_over_ssh() {
    app!(Install, "ssh-install");
    let Some(folder) = sshd() else { return };
    let _sshd = SSHD.lock().await;
    let home = fresh_home::<Install>(&folder);

    let client = Client::<Install>::connect(Target::ssh("corridor-test")).unwrap();
    assert_eq!(client.call("hi".into()).await, Ok("hi".into()));
    let installed = home
        .join(".local/share/corridor")
        .join(format!("bridge-{}", corridor::__private::BRIDGE_VERSION));
    assert!(installed.exists(), "no bridge at {}", installed.display());
}

#[tokio::test]
async fn a_changed_key_stops() {
    app!(Changed, "ssh-changed");
    let Some(folder) = sshd() else { return };
    let _sshd = SSHD.lock().await;
    fresh_home::<Changed>(&folder);
    // Another server's key, pinned for this host's name.
    let file = known_hosts(Changed::NAME);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        "corridor-test-new ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINphhm39dQ9NMLcarFGuFusIT8Lw4bIOGo+gyXlL+aJm\n",
    )
    .unwrap();

    let client = Client::<Changed>::connect(Target::ssh("corridor-test-new")).unwrap();
    let failed = wait_for(&client, |s| matches!(s, State::Failed(_))).await;
    assert_eq!(failed, State::Failed(Error::HostKeyChanged));
}

#[tokio::test]
async fn a_password_only_account_fails_with_auth_failed() {
    app!(Password, "ssh-password");
    let Some(folder) = sshd() else { return };
    let _sshd = SSHD.lock().await;
    fresh_home::<Password>(&folder);

    let client = Client::<Password>::connect(Target::ssh("corridor-test-password")).unwrap();
    let failed = wait_for(&client, |s| matches!(s, State::Failed(_))).await;
    assert!(
        matches!(&failed, State::Failed(Error::AuthFailed { reason }) if reason.contains("Permission denied")),
        "{failed:?}"
    );
}

#[tokio::test]
async fn a_stopped_server_reconnects_once_it_is_back() {
    app!(Stopped, "ssh-stopped");
    let Some(folder) = sshd() else { return };
    let _sshd = SSHD.lock().await;
    fresh_home::<Stopped>(&folder);

    let client = Client::<Stopped>::connect(Target::ssh("corridor-test")).unwrap();
    assert_eq!(client.call("hi".into()).await, Ok("hi".into()));
    sshd_running(false).await;
    wait_for(&client, |s| matches!(s, State::Reconnecting { .. })).await;
    sshd_running(true).await;
    wait_for(&client, |s| matches!(s, State::Connected(_))).await;
    assert_eq!(client.call("back".into()).await, Ok("back".into()));
}

/// The URL in the `approver` account's banner.
const APPROVAL_URL: &str = "https://login.example.com/a/approve-test";

#[tokio::test]
async fn a_banner_with_a_url_waits_for_approval_then_connects() {
    app!(Approval, "ssh-approval");
    let Some(folder) = sshd() else { return };
    let _sshd = SSHD.lock().await;
    fresh_home::<Approval>(&folder);

    let client = Client::<Approval>::connect(Target::ssh("corridor-test-approval")).unwrap();
    assert_eq!(
        wait_for(&client, |s| matches!(s, State::AwaitingApproval { .. })).await,
        State::AwaitingApproval {
            url: APPROVAL_URL.into()
        }
    );
    wait_for(&client, |s| matches!(s, State::Connected(_))).await;
    assert_eq!(client.call("hi".into()).await, Ok("hi".into()));
}

/// The same cases over `DirectSsh`, corridor's own SSH client, against the same `sshd`: the two SSH implementations
/// checked against each other. It logs in with the key `start.sh` made for the `corridor-test` hosts, and keeps each
/// app's known-hosts file in a folder of the app's own, made afresh.
#[cfg(feature = "direct-ssh")]
mod direct {
    use std::path::Path;

    use corridor::{Client, DirectTarget, Endpoint, Error, Protocol, SshKey, State, Target};

    use super::{
        APPROVAL_URL, SSHD, fingerprint, fresh_home, host_fingerprint, sshd, sshd_running, wait_for,
    };

    /// The test sshd as `user`, with the app `app`'s folder emptied.
    fn target(folder: &Path, app: &str, user: &str) -> DirectTarget {
        let app_folder = folder.join("apps").join(app);
        let _ = std::fs::remove_dir_all(&app_folder);
        Target::direct("127.0.0.1", user, app_folder).port(2222)
    }

    /// The key `start.sh` made, whose public half the sshd's user takes.
    fn key(folder: &Path) -> SshKey {
        let text = std::fs::read_to_string(folder.join("keys/client_ed25519")).unwrap();
        SshKey::from_openssh(&text, None).unwrap()
    }

    /// The sshd's user: this one.
    fn me() -> String {
        std::env::var("USER").expect("the sshd's user is this one, named in USER")
    }

    #[tokio::test]
    async fn an_unknown_key_gives_its_fingerprint_and_a_confirmed_one_connects() {
        app!(Unknown, "direct-unknown");
        let Some(folder) = sshd() else { return };
        let _sshd = SSHD.lock().await;
        fresh_home::<Unknown>(&folder);

        let client =
            Client::<Unknown>::connect(target(&folder, Unknown::NAME, &me()).key(key(&folder)))
                .unwrap();
        let State::Failed(Error::HostKeyUnknown { fingerprint }) =
            wait_for(&client, |s| matches!(s, State::Failed(_))).await
        else {
            panic!("{:?}", *client.state().borrow());
        };
        assert_eq!(fingerprint, host_fingerprint(&folder));

        client.trust_host_key(&fingerprint).await.unwrap();
        wait_for(&client, |s| matches!(s, State::Connected(_))).await;
        assert_eq!(client.call("hi".into()).await, Ok("hi".into()));
    }

    #[tokio::test]
    async fn the_bridge_is_installed() {
        app!(Install, "direct-install");
        let Some(folder) = sshd() else { return };
        let _sshd = SSHD.lock().await;
        let home = fresh_home::<Install>(&folder);

        let target = target(&folder, Install::NAME, &me())
            .key(key(&folder))
            .host_key(host_fingerprint(&folder));
        let client = Client::<Install>::connect(target).unwrap();
        assert_eq!(client.call("hi".into()).await, Ok("hi".into()));
        let installed = home
            .join(".local/share/corridor")
            .join(format!("bridge-{}", corridor::__private::BRIDGE_VERSION));
        assert!(installed.exists(), "no bridge at {}", installed.display());
    }

    #[tokio::test]
    async fn a_changed_key_stops() {
        app!(Changed, "direct-changed");
        let Some(folder) = sshd() else { return };
        let _sshd = SSHD.lock().await;
        fresh_home::<Changed>(&folder);

        // Another key's fingerprint pinned: the client key's, a real one but not the server's.
        let target = target(&folder, Changed::NAME, &me())
            .key(key(&folder))
            .host_key(fingerprint(&folder.join("keys/client_ed25519.pub")));
        let client = Client::<Changed>::connect(target).unwrap();
        let failed = wait_for(&client, |s| matches!(s, State::Failed(_))).await;
        assert_eq!(failed, State::Failed(Error::HostKeyChanged));
    }

    #[tokio::test]
    async fn a_password_only_account_fails_with_auth_failed() {
        app!(Password, "direct-password");
        let Some(folder) = sshd() else { return };
        let _sshd = SSHD.lock().await;
        fresh_home::<Password>(&folder);

        // The key, which the account doesn't take, then a password that isn't its own.
        for password in [None, Some("not the password")] {
            let mut target = target(&folder, Password::NAME, "pat")
                .key(key(&folder))
                .host_key(host_fingerprint(&folder));
            if let Some(password) = password {
                target = target.password(password);
            }
            let client = Client::<Password>::connect(target).unwrap();
            let failed = wait_for(&client, |s| matches!(s, State::Failed(_))).await;
            assert!(
                matches!(&failed, State::Failed(Error::AuthFailed { .. })),
                "{password:?}: {failed:?}"
            );
            client.close().await;
        }
    }

    #[tokio::test]
    async fn a_banner_with_a_url_waits_for_approval_then_connects() {
        app!(Approval, "direct-approval");
        let Some(folder) = sshd() else { return };
        let _sshd = SSHD.lock().await;
        fresh_home::<Approval>(&folder);

        let target = target(&folder, Approval::NAME, "approver")
            .key(key(&folder))
            .host_key(host_fingerprint(&folder));
        let client = Client::<Approval>::connect(target).unwrap();
        assert_eq!(
            wait_for(&client, |s| matches!(s, State::AwaitingApproval { .. })).await,
            State::AwaitingApproval {
                url: APPROVAL_URL.into()
            }
        );
        wait_for(&client, |s| matches!(s, State::Connected(_))).await;
        assert_eq!(client.call("hi".into()).await, Ok("hi".into()));
    }

    #[tokio::test]
    async fn a_stopped_server_reconnects_once_it_is_back() {
        app!(Stopped, "direct-stopped");
        let Some(folder) = sshd() else { return };
        let _sshd = SSHD.lock().await;
        fresh_home::<Stopped>(&folder);

        let target = target(&folder, Stopped::NAME, &me())
            .key(key(&folder))
            .host_key(host_fingerprint(&folder));
        let client = Client::<Stopped>::connect(target).unwrap();
        assert_eq!(client.call("hi".into()).await, Ok("hi".into()));
        sshd_running(false).await;
        wait_for(&client, |s| matches!(s, State::Reconnecting { .. })).await;
        sshd_running(true).await;
        wait_for(&client, |s| matches!(s, State::Connected(_))).await;
        assert_eq!(client.call("back".into()).await, Ok("back".into()));
    }
}
