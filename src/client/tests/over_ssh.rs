//! The client over `SystemSsh` and the `OpenSsh` route, with a fake `ssh` in place of the system's: it plays a
//! server as the test's `mode` file says (an unknown or changed key, a refused login, a host that is down), and
//! otherwise runs the command in a home with the real bridge installed and the endpoint served. Real SSH is CI's SSH
//! test job.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::over_local::{home_with_bridge, quick, wait_for};
use super::*;
use crate::testing::{TempDir, serve_endpoint};

/// The fake programs, the remote's home, and corridor's known-hosts file.
struct Setup {
    folder: TempDir,
    _home: TempDir,
    ssh: PathBuf,
    keygen: PathBuf,
    known_hosts: PathBuf,
}

fn executable(path: &Path, script: &str) {
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn setup(mode: &str) -> Setup {
    let folder = TempDir::new("ssh");
    let home = home_with_bridge();
    serve_endpoint(home.path());
    let dir = folder.path().to_str().unwrap().to_owned();
    let known_hosts = folder.path().join("keys/known_hosts");
    let ours = known_hosts.to_str().unwrap().to_owned();
    let home_path = home.path().to_str().unwrap().to_owned();
    for path in [&dir, &ours, &home_path] {
        assert!(!path.contains('\''), "a temporary path has a quote");
    }
    fs::write(folder.path().join("mode"), mode).unwrap();
    let ssh = folder.path().join("ssh");
    executable(
        &ssh,
        &format!(
            r#"#!/bin/sh
dir='{dir}'
if [ "$1" = -G ]; then
  printf 'hostname build-box\nuserknownhostsfile ~/.ssh/known_hosts ~/.ssh/known_hosts2\n'
  exit 0
fi
printf '%s\n' "$*" >> "$dir/calls"
scan= files= command=
for a; do
  case $a in
    StrictHostKeyChecking=accept-new) scan=1 ;;
    UserKnownHostsFile=*) files=${{a#UserKnownHostsFile=}} ;;
  esac
  command=$a
done
if [ -n "$scan" ]; then
  f=${{files#\"}}; f=${{f%\"}}
  echo 'build-box ssh-ed25519 AAAAfakekey' > "$f"
  echo 'me@build-box: Permission denied (publickey).' >&2
  exit 255
fi
case $(cat "$dir/mode") in
  auth) echo 'me@build-box: Permission denied (publickey,password).' >&2; exit 255 ;;
  changed) echo 'Host key for build-box has changed and you have requested strict checking.' >&2
    echo 'Host key verification failed.' >&2; exit 255 ;;
  down) echo 'ssh: connect to host build-box port 22: Connection refused' >&2; exit 255 ;;
  approve) echo '# Tailscale SSH requires an additional check.' >&2
    echo '# To authenticate, visit: https://login.tailscale.com/a/1a2b3c4d' >&2
    while [ ! -e "$dir/approved" ]; do sleep 0.05; done ;;
esac
if ! grep -q AAAAfakekey '{ours}' 2>/dev/null; then
  echo 'No ED25519 host key is known for build-box and you have requested strict checking.' >&2
  echo 'Host key verification failed.' >&2
  exit 255
fi
exec env -i HOME='{home_path}' PATH="$PATH" sh -c "$command"
"#
        ),
    );
    let keygen = folder.path().join("ssh-keygen");
    executable(
        &keygen,
        "#!/bin/sh\n[ \"$1 $2\" = '-l -f' ] && grep -q AAAAfakekey \"$3\" && \
         echo '256 SHA256:fakeprint build-box (ED25519)'\n",
    );
    Setup {
        folder,
        _home: home,
        ssh,
        keygen,
        known_hosts,
    }
}

impl Setup {
    fn connect(&self) -> Client<Notes> {
        self.connect_with(quick())
    }

    fn connect_with(&self, timing: Timing) -> Client<Notes> {
        Builder::<Notes>::new(Target::ssh("me@build-box"))
            .known_hosts(&self.known_hosts)
            .programs(&self.ssh, &self.keygen)
            .timing(timing)
            .connect()
            .unwrap()
    }

    fn trust_the_fake_key(&self) {
        fs::create_dir_all(self.known_hosts.parent().unwrap()).unwrap();
        fs::write(&self.known_hosts, "build-box ssh-ed25519 AAAAfakekey\n").unwrap();
    }

    fn set_mode(&self, mode: &str) {
        fs::write(self.folder.path().join("mode"), mode).unwrap();
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.folder.path().join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn files_beside_known_hosts(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.known_hosts.parent().unwrap())
            .map(|entries| {
                entries
                    .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }
}

async fn failed(client: &Client<Notes>) -> Error {
    match wait_for(client, |s| matches!(s, State::Failed(_))).await {
        State::Failed(error) => error,
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn an_unknown_host_waits_for_the_user_to_confirm_its_fingerprint() {
    let setup = setup("ok");
    let client = setup.connect();
    assert_eq!(
        failed(&client).await,
        Error::HostKeyUnknown {
            fingerprint: "SHA256:fakeprint".into()
        }
    );
    assert_eq!(
        setup.files_beside_known_hosts(),
        Vec::<String>::new(),
        "nothing is written before the user confirms, and the scratch file is gone"
    );
    assert_eq!(
        client.call(Call::Echo("hi".into())).await,
        Err(Error::HostKeyUnknown {
            fingerprint: "SHA256:fakeprint".into()
        })
    );

    assert_eq!(
        client
            .trust_host_key("SHA256:another")
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    assert!(!setup.known_hosts.exists());

    client.trust_host_key("SHA256:fakeprint").await.unwrap();
    assert_eq!(
        fs::read_to_string(&setup.known_hosts).unwrap(),
        "build-box ssh-ed25519 AAAAfakekey\n"
    );
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));
    assert!(matches!(*client.state().borrow(), State::Connected(_)));
    client.close().await;
}

#[tokio::test]
async fn a_known_host_connects_with_the_users_files_first_and_corridors_last() {
    let setup = setup("ok");
    fs::create_dir_all(setup.known_hosts.parent().unwrap()).unwrap();
    fs::write(&setup.known_hosts, "build-box ssh-ed25519 AAAAfakekey\n").unwrap();
    let client = setup.connect();
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));
    let calls = setup.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(
        calls[0].contains(&format!(
            "-o StrictHostKeyChecking=yes -o UpdateHostKeys=no -o ClearAllForwardings=yes -o ForwardAgent=no \
             -o UserKnownHostsFile=\"~/.ssh/known_hosts\" \"~/.ssh/known_hosts2\" \"{}\" -- me@build-box exec sh -c '",
            setup.known_hosts.display()
        )),
        "{calls:?}"
    );
    client.close().await;
}

#[tokio::test]
async fn a_refused_login_fails_with_ssh_s_reason() {
    let setup = setup("auth");
    let client = setup.connect();
    assert_eq!(
        failed(&client).await,
        Error::AuthFailed {
            reason: "me@build-box: Permission denied (publickey,password).".into()
        }
    );
}

#[tokio::test]
async fn a_changed_key_is_a_hard_stop_and_cant_be_trusted() {
    let setup = setup("changed");
    let client = setup.connect();
    assert_eq!(failed(&client).await, Error::HostKeyChanged);
    assert_eq!(
        client
            .trust_host_key("SHA256:fakeprint")
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    assert!(!setup.known_hosts.exists());
    assert_eq!(setup.calls().len(), 1, "it isn't retried by itself");
}

#[tokio::test]
async fn a_host_that_is_down_is_retried_until_it_is_up() {
    let setup = setup("down");
    fs::create_dir_all(setup.known_hosts.parent().unwrap()).unwrap();
    fs::write(&setup.known_hosts, "build-box ssh-ed25519 AAAAfakekey\n").unwrap();
    let client = setup.connect();
    wait_for(&client, |s| matches!(s, State::Reconnecting { .. })).await;
    setup.set_mode("ok");
    assert_eq!(
        client.call(Call::Echo("back".into())).await,
        Ok("back".into())
    );
    assert!(setup.calls().len() >= 2);
    client.close().await;
}

#[tokio::test]
async fn a_tailscale_check_waits_for_the_users_approval_however_long_then_connects() {
    let setup = setup("approve");
    setup.trust_the_fake_key();
    let ping_after = Duration::from_millis(200);
    let client = setup.connect_with(Timing {
        ping_after,
        ..quick()
    });
    assert_eq!(
        wait_for(&client, |s| matches!(s, State::AwaitingApproval { .. })).await,
        State::AwaitingApproval {
            url: "https://login.tailscale.com/a/1a2b3c4d".into()
        }
    );
    // Held for many times the deadline a silent link is given up after, as a user reading the page would.
    tokio::time::sleep(ping_after * 10).await;
    assert!(matches!(
        *client.state().borrow(),
        State::AwaitingApproval { .. }
    ));
    assert_eq!(setup.calls().len(), 1, "the held login isn't retried");
    fs::write(setup.folder.path().join("approved"), "").unwrap();
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));
    client.close().await;
}

#[test]
fn system_ssh_hands_over_an_https_url_from_stderr_only() {
    use crate::transport::Transport;
    use crate::transport::ssh::SystemSsh;
    use crate::transport::ssh::open_ssh::OpenSsh;

    let transport = SystemSsh::new(OpenSsh::new(
        "me@build-box".into(),
        "/unused/known_hosts".into(),
    ));
    assert_eq!(
        transport
            .approval_url("# To authenticate, visit: https://login.tailscale.com/a/1a2b3c4d")
            .as_deref(),
        Some("https://login.tailscale.com/a/1a2b3c4d")
    );
    for line in [
        "# Tailscale SSH requires an additional check.",
        "Visit http://login.example.com/a/1",
        "Warning: Permanently added 'build-box' to the list of known hosts.",
    ] {
        assert_eq!(transport.approval_url(line), None, "{line:?}");
    }
}

#[tokio::test]
async fn an_ssh_destination_that_could_be_an_option_is_refused() {
    let error = Client::<Notes>::connect(Target::ssh("-oProxyCommand=touch /tmp/x")).unwrap_err();
    assert!(
        matches!(&error, Error::InvalidTarget { reason } if reason.contains("-oProxyCommand")),
        "{error:?}"
    );
    assert!(!error.is_retryable());
}
