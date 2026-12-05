//! The direct transport's test server (`scenarios/direct_server.rs`), checked on its own with `russh`'s client: each
//! switch does what the transport's tests will rely on.

#![cfg(all(unix, feature = "direct-ssh"))]

#[path = "scenarios/direct_server.rs"]
mod direct_server;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::client::{self, AuthResult, Handle};
use russh::keys::{PrivateKey, PrivateKeyWithHashAlg, PublicKey};
use russh::{ChannelMsg, MethodKind, MethodSet};
use tokio::time::timeout;

use direct_server::{DirectServer, Method, Settings, host_key};

/// The client's record of the server: the host keys it was shown and the banners it was sent.
#[derive(Default)]
struct ClientLog {
    host_keys: Vec<PublicKey>,
    banners: Vec<String>,
}

/// A client that takes any host key and notes what it sees.
struct Client(Arc<Mutex<ClientLog>>);

#[allow(
    clippy::unused_async_trait_impl,
    reason = "russh's handler is written as async fns; these answer at once"
)]
impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        if let russh::keys::PublicKeyOrCertificate::PublicKey { key, .. } = key {
            self.0.lock().unwrap().host_keys.push(key.clone());
        }
        Ok(true)
    }

    async fn auth_banner(
        &mut self,
        banner: &str,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        self.0.lock().unwrap().banners.push(banner.to_owned());
        Ok(())
    }
}

async fn connect_with(
    server: &DirectServer,
    config: client::Config,
) -> (Handle<Client>, Arc<Mutex<ClientLog>>) {
    let seen = Arc::new(Mutex::new(ClientLog::default()));
    let handle = client::connect(
        Arc::new(config),
        ("127.0.0.1", server.port()),
        Client(Arc::clone(&seen)),
    )
    .await
    .unwrap();
    (handle, seen)
}

async fn connect(server: &DirectServer) -> (Handle<Client>, Arc<Mutex<ClientLog>>) {
    connect_with(server, client::Config::default()).await
}

/// A server that lets anyone in with `none`.
async fn open_server(home: &Path) -> DirectServer {
    let settings = Settings {
        offers: vec![Method::None],
        ..Settings::new()
    };
    DirectServer::start(home, settings).await
}

/// A session logged in with `none`.
async fn logged_in(server: &DirectServer) -> Handle<Client> {
    let (mut handle, _) = connect(server).await;
    assert_eq!(
        handle.authenticate_none("ana").await.unwrap(),
        AuthResult::Success
    );
    handle
}

/// A command's result: its stdout, its stderr and its exit status.
#[derive(Debug, PartialEq, Eq)]
struct CommandResult {
    stdout: String,
    stderr: String,
    status: Option<u32>,
}

/// Runs `command` on a new channel, sending `input` and EOF, and collects what comes back until the channel closes.
async fn exec(handle: &Handle<Client>, command: &str, input: &[u8]) -> CommandResult {
    let mut channel = handle.channel_open_session().await.unwrap();
    channel.exec(true, command).await.unwrap();
    if !input.is_empty() {
        channel.data_bytes(input.to_vec()).await.unwrap();
    }
    channel.eof().await.unwrap();
    let (mut output, mut errors, mut status) = (Vec::new(), Vec::new(), None);
    while let Some(message) = timeout(Duration::from_secs(10), channel.wait())
        .await
        .unwrap()
    {
        match message {
            ChannelMsg::Data { data } => output.extend_from_slice(&data),
            ChannelMsg::ExtendedData { data, ext: 1 } => errors.extend_from_slice(&data),
            ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
            _ => {}
        }
    }
    CommandResult {
        stdout: String::from_utf8(output).unwrap(),
        stderr: String::from_utf8(errors).unwrap(),
        status,
    }
}

fn methods(kinds: &[MethodKind]) -> MethodSet {
    MethodSet::from(kinds)
}

fn refused(kinds: &[MethodKind]) -> AuthResult {
    AuthResult::Failure {
        remaining_methods: methods(kinds),
        partial_success: false,
    }
}

fn signing(key: &PrivateKey) -> PrivateKeyWithHashAlg {
    PrivateKeyWithHashAlg::new(Arc::new(key.clone()), None)
}

// The commands.

#[tokio::test]
async fn a_command_runs_through_sh_in_its_home_without_the_servers_environment() {
    let home = TempDir::new();
    let server = open_server(home.path()).await;
    let handle = logged_in(&server).await;
    let result = exec(
        &handle,
        "printf '%s|%s|%s' \"$HOME\" \"$PWD\" \"${CARGO_PKG_NAME:-unset}\"; echo oops >&2; exit 3",
        b"",
    )
    .await;
    let home = home.path().display();
    assert_eq!(
        result,
        CommandResult {
            stdout: format!("{home}|{home}|unset"),
            stderr: "oops\n".to_owned(),
            status: Some(3),
        }
    );
    assert_eq!(server.log().commands.len(), 1);
}

#[tokio::test]
async fn a_commands_stdin_is_the_channels_data_until_its_eof() {
    let home = TempDir::new();
    let server = open_server(home.path()).await;
    let handle = logged_in(&server).await;
    let result = exec(&handle, "cat; echo done", b"hello\n").await;
    assert_eq!(
        (result.stdout.as_str(), result.status),
        ("hello\ndone\n", Some(0))
    );
}

#[tokio::test]
async fn a_missing_program_exits_127_as_sh_says() {
    let home = TempDir::new();
    let server = open_server(home.path()).await;
    let handle = logged_in(&server).await;
    let result = exec(&handle, "exec corridor-test-no-such-program", b"").await;
    assert_eq!(result.status, Some(127));
    assert_ne!(result.stderr, "");
}

#[tokio::test]
async fn commands_share_one_session() {
    let home = TempDir::new();
    let server = open_server(home.path()).await;
    let handle = logged_in(&server).await;
    assert_eq!(exec(&handle, "echo one > note", b"").await.status, Some(0));
    assert_eq!(exec(&handle, "cat note", b"").await.stdout, "one\n");
    let log = server.log();
    assert_eq!(
        (log.connections, log.commands),
        (1, vec!["echo one > note".to_owned(), "cat note".to_owned()])
    );
}

#[tokio::test]
async fn a_channel_that_goes_away_ends_its_command() {
    let home = TempDir::new();
    let server = open_server(home.path()).await;
    let handle = logged_in(&server).await;
    let channel = handle.channel_open_session().await.unwrap();
    channel
        .exec(true, "echo $$ > pid; exec sleep 30")
        .await
        .unwrap();
    let pid = home.path().join("pid");
    let pid = wait_for_file(&pid).await;
    assert!(running(&pid));
    drop(channel);
    drop(handle);
    for _ in 0..200 {
        if !running(&pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the command outlived its channel");
}

// The host key.

#[tokio::test]
async fn the_server_shows_its_host_key_and_a_changed_one_on_the_same_port() {
    let home = TempDir::new();
    let first = host_key();
    let settings = Settings {
        host_key: first.clone(),
        ..Settings::new()
    };
    let server = DirectServer::start(home.path(), settings).await;
    let (_, seen) = connect(&server).await;
    assert_eq!(
        seen.lock().unwrap().host_keys,
        vec![first.public_key().clone()]
    );

    let second = host_key();
    server.settings().host_key = second.clone();
    let (_, seen) = connect(&server).await;
    assert_eq!(
        seen.lock().unwrap().host_keys,
        vec![second.public_key().clone()]
    );
    assert_ne!(first.public_key(), second.public_key());
}

// Logging in.

#[tokio::test]
async fn none_offered_lets_the_client_in_with_nothing_else_tried() {
    let home = TempDir::new();
    let server = open_server(home.path()).await;
    let _handle = logged_in(&server).await;
    assert_eq!(
        server.log().attempts,
        vec![("ana".to_owned(), Method::None)]
    );
}

#[tokio::test]
async fn none_refused_lists_the_methods_offered_and_the_key_gets_in() {
    let home = TempDir::new();
    let key = host_key();
    let settings = Settings {
        key: Some(key.public_key().clone()),
        ..Settings::new()
    };
    let server = DirectServer::start(home.path(), settings).await;
    let (mut handle, _) = connect(&server).await;
    assert_eq!(
        handle.authenticate_none("ana").await.unwrap(),
        refused(&[MethodKind::PublicKey, MethodKind::Password])
    );
    assert_eq!(
        handle
            .authenticate_publickey("ana", signing(&key))
            .await
            .unwrap(),
        AuthResult::Success
    );
    assert_eq!(
        server.log().attempts,
        vec![
            ("ana".to_owned(), Method::None),
            ("ana".to_owned(), Method::PublicKey)
        ]
    );
}

#[tokio::test]
async fn a_key_the_server_doesnt_take_is_refused_and_the_password_gets_in() {
    let home = TempDir::new();
    let settings = Settings {
        key: Some(host_key().public_key().clone()),
        password: Some("right".to_owned()),
        ..Settings::new()
    };
    let server = DirectServer::start(home.path(), settings).await;
    let (mut handle, _) = connect(&server).await;
    let both = refused(&[MethodKind::PublicKey, MethodKind::Password]);
    assert_eq!(
        handle
            .authenticate_publickey("ana", signing(&host_key()))
            .await
            .unwrap(),
        both
    );
    assert_eq!(
        handle.authenticate_password("ana", "wrong").await.unwrap(),
        both
    );
    assert_eq!(
        handle.authenticate_password("ana", "right").await.unwrap(),
        AuthResult::Success
    );
}

#[tokio::test]
async fn a_method_not_offered_is_refused_even_with_the_right_secret() {
    let home = TempDir::new();
    let key = host_key();
    let settings = Settings {
        offers: vec![Method::Password],
        key: Some(key.public_key().clone()),
        password: Some("right".to_owned()),
        ..Settings::new()
    };
    let server = DirectServer::start(home.path(), settings).await;
    let (mut handle, _) = connect(&server).await;
    let password_only = refused(&[MethodKind::Password]);
    assert_eq!(
        handle
            .authenticate_publickey("ana", signing(&key))
            .await
            .unwrap(),
        password_only
    );
    let attempts = server.log().attempts;
    assert_eq!(attempts, vec![("ana".to_owned(), Method::PublicKey)]);
    assert_eq!(
        handle.authenticate_password("ana", "right").await.unwrap(),
        AuthResult::Success
    );
}

#[tokio::test]
async fn a_banner_reaches_the_client_before_its_login_is_answered() {
    let home = TempDir::new();
    let settings = Settings {
        offers: vec![Method::None],
        banner: Some("Approve at https://login.example.com/a/1\n".to_owned()),
        ..Settings::new()
    };
    let server = DirectServer::start(home.path(), settings).await;
    let (mut handle, seen) = connect(&server).await;
    assert_eq!(
        handle.authenticate_none("ana").await.unwrap(),
        AuthResult::Success
    );
    assert_eq!(
        seen.lock().unwrap().banners,
        vec!["Approve at https://login.example.com/a/1\n".to_owned()]
    );
}

#[tokio::test]
async fn a_held_login_waits_for_its_release() {
    let home = TempDir::new();
    let settings = Settings {
        offers: vec![Method::None],
        banner: Some("Approve at https://login.example.com/a/1\n".to_owned()),
        holds_login: true,
        ..Settings::new()
    };
    let server = DirectServer::start(home.path(), settings).await;
    let (mut handle, seen) = connect(&server).await;
    let login = handle.authenticate_none("ana");
    tokio::pin!(login);
    assert!(
        timeout(Duration::from_millis(300), &mut login)
            .await
            .is_err()
    );
    server.release();
    assert_eq!(login.await.unwrap(), AuthResult::Success);
    // The banner came with the login's answer, before it (`russh`'s server writes nothing while a login is held).
    assert_eq!(seen.lock().unwrap().banners.len(), 1);
}

// Before a command.

#[tokio::test]
async fn text_on_stderr_comes_before_a_held_command_which_runs_once_released() {
    let home = TempDir::new();
    let settings = Settings {
        offers: vec![Method::None],
        stderr: Some("Approve at https://login.example.com/a/2\n".to_owned()),
        holds_command: true,
        ..Settings::new()
    };
    let server = DirectServer::start(home.path(), settings).await;
    let handle = logged_in(&server).await;
    let mut channel = handle.channel_open_session().await.unwrap();
    channel.exec(true, "echo ran").await.unwrap();
    channel.eof().await.unwrap();
    let mut errors = Vec::new();
    while errors.is_empty() {
        match timeout(Duration::from_secs(10), channel.wait())
            .await
            .unwrap()
        {
            Some(ChannelMsg::ExtendedData { data, ext: 1 }) => errors.extend_from_slice(&data),
            Some(ChannelMsg::Data { .. }) => panic!("the held command ran"),
            Some(_) => {}
            None => panic!("the channel closed"),
        }
    }
    assert_eq!(errors, b"Approve at https://login.example.com/a/2\n");
    assert!(
        timeout(Duration::from_millis(300), channel.wait())
            .await
            .is_err()
    );
    server.release();
    let mut output = Vec::new();
    while let Some(message) = timeout(Duration::from_secs(10), channel.wait())
        .await
        .unwrap()
    {
        if let ChannelMsg::Data { data } = message {
            output.extend_from_slice(&data);
        }
    }
    assert_eq!(output, b"ran\n");
}

// Going silent.

#[tokio::test]
async fn a_silent_server_lets_keep_alives_end_the_session_and_answers_the_next() {
    let home = TempDir::new();
    let server = open_server(home.path()).await;
    let config = client::Config {
        keepalive_interval: Some(Duration::from_millis(100)),
        keepalive_max: 3,
        ..Default::default()
    };
    let (mut handle, _) = connect_with(&server, config).await;
    assert_eq!(
        handle.authenticate_none("ana").await.unwrap(),
        AuthResult::Success
    );
    assert_eq!(exec(&handle, "echo up", b"").await.stdout, "up\n");
    server.silence();
    timeout(Duration::from_secs(5), async {
        while !handle.is_closed() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the keep-alives didn't end the session");
    let handle = logged_in(&server).await;
    assert_eq!(exec(&handle, "echo back", b"").await.stdout, "back\n");
}

// What corridor never asks for.

#[tokio::test]
async fn a_pty_an_agent_a_shell_and_forwarding_are_refused_and_logged() {
    let home = TempDir::new();
    let server = open_server(home.path()).await;
    let handle = logged_in(&server).await;
    let channel = handle.channel_open_session().await.unwrap();
    assert!(
        channel
            .request_pty(true, "xterm", 80, 24, 0, 0, &[])
            .await
            .is_ok()
    );
    channel.agent_forward(true).await.unwrap();
    channel.set_env(true, "LANG", "C").await.unwrap();
    channel.request_shell(true).await.unwrap();
    assert!(
        handle
            .channel_open_direct_tcpip("127.0.0.1", 22, "127.0.0.1", 5000)
            .await
            .is_err()
    );
    assert!(handle.tcpip_forward("127.0.0.1", 0).await.is_err());
    // A command after them, so the requests above have all been handled when it answers.
    assert_eq!(exec(&handle, "true", b"").await.status, Some(0));
    assert_eq!(
        server.log().refused,
        vec![
            "pty-req",
            "auth-agent-req",
            "env",
            "shell",
            "direct-tcpip",
            "tcpip-forward"
        ]
    );
}

/// Waits up to 5 s for `path` to hold a line, and gives it.
async fn wait_for_file(path: &Path) -> String {
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(path)
            && text.ends_with('\n')
        {
            return text.trim().to_owned();
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("{} didn't come", path.display());
}

/// Whether the process `pid` is still running.
fn running(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// A folder of its own under the system's temporary folder, deleted when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "corridor-direct-server-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
