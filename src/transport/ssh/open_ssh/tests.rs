use super::*;

const UNKNOWN: &str = "No ED25519 host key is known for build-box and you have requested strict checking.\r\n\
                       Host key verification failed.\r\n";

const CHANGED: &str = "\
@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@
@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @
@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@
IT IS POSSIBLE THAT SOMEONE IS DOING SOMETHING NASTY!
Someone could be eavesdropping on you right now (man-in-the-middle attack)!
It is also possible that a host key has just been changed.
The fingerprint for the ED25519 key sent by the remote host is
SHA256:mYw3G0fZ5vYxQkR6l0yJ2r9m1JcXk8b5nq2Q4uV7aBc.
Please contact your system administrator.
Add correct host key in /home/me/.ssh/known_hosts to get rid of this message.
Offending ED25519 key in /home/me/.ssh/known_hosts:3
Host key for build-box has changed and you have requested strict checking.
Host key verification failed.
";

#[test]
fn ssh_errors_map_to_corridors() {
    assert_eq!(refusal(UNKNOWN), Refusal::HostKeyUnknown);
    assert_eq!(refusal(CHANGED), Refusal::HostKeyChanged);
    assert_eq!(
        refusal("Host key for build-box has changed and you have requested strict checking.\n"),
        Refusal::HostKeyChanged
    );
    assert_eq!(
        refusal(
            "@    WARNING: POSSIBLE DNS SPOOFING DETECTED!          @\nHost key verification failed.\n"
        ),
        Refusal::HostKeyChanged
    );
    assert_eq!(
        refusal(
            "Warning: Permanently added 'jump' (ED25519) to the list of known hosts.\r\nme@build-box: Permission denied (publickey,password).\r\n"
        ),
        Refusal::AuthFailed("me@build-box: Permission denied (publickey,password).".into())
    );
    assert_eq!(
        refusal("Received disconnect from 10.0.0.2 port 22:2: Too many authentication failures\n"),
        Refusal::AuthFailed(
            "Received disconnect from 10.0.0.2 port 22:2: Too many authentication failures".into()
        )
    );
}

#[test]
fn network_errors_are_left_to_retry() {
    for stderr in [
        "ssh: connect to host build-box port 22: Connection refused\n",
        "ssh: Could not resolve hostname nowhere: nodename nor servname provided, or not known\n",
        "kex_exchange_identification: read: Connection reset by peer\n",
        "Connection closed by 10.0.0.2 port 22\n",
        "Host key verification failed.\n",
        "",
    ] {
        assert_eq!(refusal(stderr), Refusal::Other, "{stderr}");
    }
}

#[test]
fn the_route_adds_corridors_known_hosts_after_the_users_own() {
    let config = "user me\nhostname 10.0.0.2\nport 22\n\
                  userknownhostsfile ~/.ssh/known_hosts ~/.ssh/known_hosts2 /etc/extra_hosts\nbatchmode no\n";
    let files = user_known_hosts(config).unwrap();
    assert_eq!(
        files,
        [
            "~/.ssh/known_hosts",
            "~/.ssh/known_hosts2",
            "/etc/extra_hosts"
        ]
    );
    let ours = quote(Path::new(
        "/Users/me/Library/Application Support/notes/corridor/known_hosts",
    ))
    .unwrap();
    assert_eq!(
        dial_arguments(&files, &ours, "me@build-box"),
        [
            "-o",
            "UserKnownHostsFile=\"~/.ssh/known_hosts\" \"~/.ssh/known_hosts2\" \"/etc/extra_hosts\" \
             \"/Users/me/Library/Application Support/notes/corridor/known_hosts\"",
            "--",
            "me@build-box",
        ]
    );
}

#[test]
fn without_userknownhostsfile_from_ssh_the_default_is_used() {
    assert_eq!(user_known_hosts("user me\nport 22\n"), None);
    assert_eq!(user_known_hosts("userknownhostsfile \n"), None);
}

#[test]
fn a_path_with_a_double_quote_cant_go_in_an_option() {
    assert_eq!(
        quote(Path::new("/tmp/a\"b")).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
}

#[test]
fn reading_a_key_accepts_it_into_the_scratch_file_alone_and_offers_no_credential() {
    let arguments: Vec<String> = scan_arguments("\"/k/.scan-1\"", "build-box")
        .into_iter()
        .map(|argument| argument.into_string().unwrap())
        .collect();
    assert_eq!(
        arguments,
        [
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=accept-new",
            "-o",
            "UserKnownHostsFile=\"/k/.scan-1\"",
            "-o",
            "GlobalKnownHostsFile=\"/k/.scan-1\"",
            "-o",
            "UpdateHostKeys=no",
            "-o",
            "PreferredAuthentications=none",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "ControlPath=none",
            "-o",
            "ConnectTimeout=15",
            "--",
            "build-box",
            "exit 0",
        ]
    );
}

#[test]
fn the_fingerprint_is_ssh_keygens_sha256() {
    assert_eq!(
        fingerprint("256 SHA256:mYw3G0fZ5vYxQkR6l0yJ2r9m1JcXk8b5nq2Q4uV7aBc build-box (ED25519)\n"),
        Some("SHA256:mYw3G0fZ5vYxQkR6l0yJ2r9m1JcXk8b5nq2Q4uV7aBc".into())
    );
    assert_eq!(fingerprint("256 MD5:aa:bb build-box (ED25519)\n"), None);
    assert_eq!(fingerprint(""), None);
}

#[test]
fn a_destination_is_never_an_option_or_more_than_one_argument() {
    for good in [
        "build-box",
        "me@build-box",
        "me@10.0.0.2",
        "my-alias",
        "[::1]",
        "ssh://me@build-box:2222",
        "ssh://[::1]:2222",
    ] {
        assert_eq!(check_destination(good), Ok(()), "{good}");
    }
    for bad in ["", "-oProxyCommand=x", "a b", "box\n", "box\t", "box\u{7}"] {
        assert!(check_destination(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn the_default_known_hosts_file_is_the_apps_own() {
    if let Some(path) = default_known_hosts("notes") {
        assert!(
            path.ends_with("notes/corridor/known_hosts"),
            "{}",
            path.display()
        );
        assert!(path.is_absolute());
    }
}

#[cfg(unix)]
mod trusting {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::testing::TempDir;

    fn route(folder: &TempDir) -> OpenSsh {
        let route = OpenSsh::new("build-box".into(), folder.path().join("keys/known_hosts"));
        *route.waiting() = Some(UnconfirmedKey {
            fingerprint: "SHA256:right".into(),
            lines: "build-box ssh-ed25519 AAAAC3".into(),
        });
        route
    }

    #[tokio::test]
    async fn the_key_is_written_only_for_the_fingerprint_the_user_confirmed() {
        let folder = TempDir::new("trust");
        let route = route(&folder);
        let file = folder.path().join("keys/known_hosts");
        assert_eq!(
            route.trust("SHA256:wrong").await.unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(!file.exists());

        route.trust("SHA256:right").await.unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "build-box ssh-ed25519 AAAAC3\n"
        );
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );

        assert_eq!(
            route.trust("SHA256:right").await.unwrap_err().kind(),
            io::ErrorKind::InvalidInput,
            "a key is trusted once"
        );
    }

    #[tokio::test]
    async fn keys_are_added_to_the_file_and_never_replace_it() {
        let folder = TempDir::new("trust");
        let file = folder.path().join("keys/known_hosts");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "other-box ssh-ed25519 AAAAC4\n").unwrap();
        route(&folder).trust("SHA256:right").await.unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "other-box ssh-ed25519 AAAAC4\nbuild-box ssh-ed25519 AAAAC3\n"
        );
    }

    #[tokio::test]
    async fn with_no_key_waiting_nothing_is_trusted() {
        let folder = TempDir::new("trust");
        let route = OpenSsh::new("build-box".into(), folder.path().join("known_hosts"));
        assert_eq!(
            route.trust("SHA256:right").await.unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(!folder.path().join("known_hosts").exists());
    }
}
