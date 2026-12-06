use russh::keys::ssh_key::rand_core::UnwrapErr;
use russh::keys::{Algorithm, PrivateKey};

use super::*;
use crate::testing::TempDir;

fn host_key() -> PublicKey {
    PrivateKey::random(&mut UnwrapErr(getrandom::SysRng), Algorithm::Ed25519)
        .unwrap()
        .public_key()
        .clone()
}

#[test]
fn an_approval_url_is_the_first_https_one_without_its_punctuation() {
    for (line, url) in [
        (
            "To approve, visit https://login.example.com/a/1.",
            Some("https://login.example.com/a/1"),
        ),
        ("# Tailscale SSH requires an additional check.\r", None),
        (
            "\"https://login.example.com/a/2?x=1&y=2\" (open it)",
            Some("https://login.example.com/a/2?x=1&y=2"),
        ),
        (
            "<https://login.example.com/a/3>",
            Some("https://login.example.com/a/3"),
        ),
        ("http://login.example.com/a/4", None),
        ("javascript:alert(1) https:", None),
        ("https://", None),
    ] {
        assert_eq!(https_url(line).as_deref(), url, "{line:?}");
    }
}

#[test]
fn a_refused_login_names_the_methods_the_server_takes() {
    assert_eq!(
        refusal(&MethodSet::from(
            &[MethodKind::PublicKey, MethodKind::Password][..]
        )),
        "the server takes publickey, password"
    );
    assert_eq!(
        refusal(&MethodSet::empty()),
        "the server offers no login method"
    );
}

#[test]
fn a_known_hosts_line_names_the_port_only_when_it_isnt_22() {
    let key = host_key();
    let encoded = key.to_openssh().unwrap();
    assert_eq!(
        known_hosts_line("studio.local", 22, &key),
        format!("studio.local {encoded}")
    );
    assert_eq!(
        known_hosts_line("100.64.0.7", 2222, &key),
        format!("[100.64.0.7]:2222 {encoded}")
    );
}

#[tokio::test]
async fn a_host_key_is_known_unknown_or_changed_by_corridors_file() {
    let folder = TempDir::new("direct-known-hosts");
    let file = folder.path().join("known_hosts");
    let (key, other) = (host_key(), host_key());
    assert!(matches!(
        host_key_verdict(&file, "studio", 22, &key, None).await,
        HostKeyVerdict::Unknown(UnconfirmedKey { fingerprint, .. })
            if fingerprint == key.fingerprint(HashAlg::Sha256).to_string()
    ));
    std::fs::write(
        &file,
        format!(
            "# a comment\n{}\n{}\n",
            known_hosts_line("studio", 22, &key),
            known_hosts_line("other", 22, &other)
        ),
    )
    .unwrap();
    assert_eq!(
        host_key_verdict(&file, "studio", 22, &key, None).await,
        HostKeyVerdict::Known
    );
    assert_eq!(
        host_key_verdict(&file, "studio", 22, &other, None).await,
        HostKeyVerdict::Changed
    );
    assert!(
        matches!(
            host_key_verdict(&file, "studio", 2222, &key, None).await,
            HostKeyVerdict::Unknown(_)
        ),
        "another port is another host"
    );
    assert!(matches!(
        host_key_verdict(&file, "new-host", 22, &key, None).await,
        HostKeyVerdict::Unknown(_)
    ));
}

#[tokio::test]
async fn a_pinned_fingerprint_writes_its_key_and_refuses_any_other() {
    let folder = TempDir::new("direct-known-hosts");
    let file = folder.path().join("corridor").join("known_hosts");
    let key = host_key();
    let pinned = key.fingerprint(HashAlg::Sha256).to_string();
    assert_eq!(
        host_key_verdict(&file, "studio", 22, &host_key(), Some(&pinned)).await,
        HostKeyVerdict::Changed
    );
    assert!(!file.exists());
    assert_eq!(
        host_key_verdict(&file, "studio", 22, &key, Some(&pinned)).await,
        HostKeyVerdict::Known
    );
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        format!("{}\n", known_hosts_line("studio", 22, &key))
    );
}

#[test]
fn a_host_or_user_that_could_be_an_option_is_refused() {
    let folder = TempDir::new("direct-folder");
    for (host, user) in [
        ("-oProxyCommand=x", "ana"),
        ("studio", "-l"),
        ("stu dio", "ana"),
        ("studio", ""),
    ] {
        let target = crate::Target::direct(host, user, folder.path());
        assert!(
            DirectSsh::new(target, DirectTiming::default()).is_err(),
            "{host:?} {user:?}"
        );
    }
    let target = crate::Target::direct("studio.local", "ana", folder.path());
    assert!(DirectSsh::new(target, DirectTiming::default()).is_ok());
}

/// Holds for a type that wipes itself when dropped, so only such a value compiles here.
fn wipes_on_drop<T: zeroize::ZeroizeOnDrop>(_value: &T) -> bool {
    true
}

#[test]
fn the_key_and_the_password_are_wiped_once_the_transport_is_dropped() {
    let target = crate::Target::direct("studio.local", "ana", "/data")
        .key(SshKey::generate().unwrap())
        .password("hunter2");
    let transport = DirectSsh::new(target, DirectTiming::default()).unwrap();
    let login = &transport.session.login;
    let password = login.password.as_ref().unwrap();
    // The password is held in a type that wipes itself; the key's private part wipes itself too (`SshKey`'s tests).
    assert!(wipes_on_drop(&**password));
    let password = Arc::downgrade(password);
    let key = Arc::downgrade(login.key.as_ref().unwrap());
    drop(transport);
    // Nothing else holds them, so dropping the transport dropped them, and with them their bytes were wiped.
    assert!(password.upgrade().is_none());
    assert!(key.upgrade().is_none());
}

#[test]
fn a_targets_debug_shows_no_password() {
    let target = crate::Target::direct("studio.local", "ana", "/data").password("hunter2");
    let shown = format!("{target:?}");
    assert!(!shown.contains("hunter2"), "{shown}");
    assert!(shown.contains("studio.local"), "{shown}");
}
