//! The chat examples, one per endpoint kind, run as a person runs them: the remote side and the client as processes of
//! their own on this machine (`--local`, each test with a home of its own), one message from the client to the remote
//! side and one the remote side types back through the client's subscription.
//!
//! The test builds the examples and the chat library itself, once, with a nested `cargo build` into a target folder of
//! its own (the outer build holds its own), so it never runs binaries older than the code.

#![cfg(unix)]

#[cfg(feature = "direct-ssh")]
#[path = "scenarios/direct_server.rs"]
#[allow(
    dead_code,
    reason = "the server's switches that the example's test doesn't turn"
)]
mod direct_server;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};

/// How long a test waits for a line it expects.
const LIMIT: Duration = Duration::from_secs(60);

/// How often the remote side says its line again until the client shows it: until the client's subscription is open,
/// what the remote side types reaches no one.
const AGAIN: Duration = Duration::from_millis(300);

/// The examples and the chat library, built once per process; the folder they are in.
fn built() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        // target/<profile>/deps/<this test>
        let exe = std::env::current_exe().unwrap();
        let target = exe.ancestors().nth(3).unwrap().join("examples-test");
        build(
            &target,
            &[
                "--package",
                "corridor",
                "--example",
                "chat",
                "--example",
                "chat-tcp",
                "--example",
                "chat-cli",
                "--example",
                "chat-lib",
            ],
        );
        build(&target, &["--package", "corridor-example-chat-library"]);
        target.join("debug")
    })
}

fn build(target: &Path, what: &[&str]) {
    let status = std::process::Command::new(env!("CARGO"))
        .arg("build")
        .args(what)
        .arg("--manifest-path")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))
        .arg("--target-dir")
        .arg(target)
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CARGO_TARGET_DIR")
        .status()
        .unwrap();
    assert!(status.success(), "building {what:?}: {status}");
}

/// An example's binary.
fn example(name: &str) -> PathBuf {
    built().join("examples").join(name)
}

/// The `chat-direct` example, built once per process with the `direct-ssh` feature it requires.
#[cfg(feature = "direct-ssh")]
fn chat_direct() -> PathBuf {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT
        .get_or_init(|| {
            let target = built().parent().unwrap().to_owned();
            build(
                &target,
                &[
                    "--package",
                    "corridor",
                    "--features",
                    "direct-ssh",
                    "--example",
                    "chat-direct",
                ],
            );
            target.join("debug/examples/chat-direct")
        })
        .clone()
}

/// The chat library.
fn chat_library() -> PathBuf {
    built().join(format!(
        "{}corridor_example_chat_library{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ))
}

/// A program running with its input and output piped: its output kept, line by line.
struct ChildProgram {
    name: &'static str,
    child: Child,
    input: ChildStdin,
    lines: Arc<Mutex<Vec<String>>>,
}

impl ChildProgram {
    fn start(name: &'static str, program: &Path, args: &[&str]) -> Self {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let lines = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&lines);
        tokio::spawn(async move {
            let mut output = BufReader::new(output).lines();
            while let Ok(Some(line)) = output.next_line().await {
                kept.lock().unwrap().push(line);
            }
        });
        Self {
            name,
            child,
            input,
            lines,
        }
    }

    async fn say(&mut self, line: &str) {
        self.input
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
        self.input.flush().await.unwrap();
    }

    fn has(&self, wanted: &str) -> bool {
        self.lines
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains(wanted))
    }

    /// Waits until a line contains `wanted`.
    async fn wait_for(&mut self, wanted: &str) {
        let found = tokio::time::timeout(LIMIT, async {
            while !self.has(wanted) {
                if let Ok(Some(status)) = self.child.try_wait() {
                    panic!("{} ended ({status}) before printing {wanted:?}", self.name);
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        assert!(
            found.is_ok(),
            "{} printed no {wanted:?}; it printed {:#?}",
            self.name,
            self.lines.lock().unwrap()
        );
    }
}

/// A home of its own under the temporary folder, deleted when dropped; short, as a Unix socket's path must be.
struct Home(PathBuf);

impl Home {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "corridor-ex-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn arg(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// One message each way between `remote`, the person on the remote side, and `client`.
async fn chat(mut remote: ChildProgram, mut client: ChildProgram) {
    client.wait_for("-- connected").await;
    client.say("hello from the client").await;
    client.wait_for("✓").await;
    remote.wait_for("them: hello from the client").await;

    let shown = tokio::time::timeout(LIMIT, async {
        while !client.has("them: hello from the remote") {
            remote.say("hello from the remote").await;
            tokio::time::sleep(AGAIN).await;
        }
    })
    .await;
    assert!(
        shown.is_ok(),
        "the client never showed the remote side's message; it printed {:#?}",
        client.lines.lock().unwrap()
    );
}

#[tokio::test]
async fn chat_over_a_unix_socket() {
    let home = Home::new();
    let chat_example = example("chat");
    let mut remote = ChildProgram::start(
        "chat serve",
        &chat_example,
        &["serve", "--local", "--home", home.arg()],
    );
    remote.wait_for("serving on").await;
    let client = ChildProgram::start("chat", &chat_example, &["--local", "--home", home.arg()]);
    chat(remote, client).await;
}

#[tokio::test]
async fn chat_over_a_tcp_port() {
    let home = Home::new();
    let chat_example = example("chat-tcp");
    let mut remote = ChildProgram::start("chat-tcp serve", &chat_example, &["serve"]);
    remote.wait_for("serving on").await;
    let client = ChildProgram::start(
        "chat-tcp",
        &chat_example,
        &["--local", "--home", home.arg()],
    );
    chat(remote, client).await;
}

#[tokio::test]
async fn chat_through_a_command() {
    let home = Home::new();
    let chat_example = example("chat-cli");
    let mut remote = ChildProgram::start(
        "chat-cli say",
        &chat_example,
        &["say", "--local", "--home", home.arg()],
    );
    remote.wait_for("chatting through").await;
    let client = ChildProgram::start(
        "chat-cli",
        &chat_example,
        &["--local", "--home", home.arg()],
    );
    chat(remote, client).await;
}

/// `chat-direct` against an SSH server in this process on a loopback port, which takes a password and not the key the
/// example makes, running commands in a home where `chat serve` listens: the first connection's steps, then the chat.
#[cfg(feature = "direct-ssh")]
#[tokio::test]
async fn chat_over_corridors_own_ssh_client() {
    use direct_server::{DirectServer, Method, Settings};
    use std::os::unix::fs::PermissionsExt;

    let home = Home::new();
    let folder = Home::new();
    let settings = Settings {
        password: Some("secret".into()),
        ..Settings::new()
    };
    let fingerprint = settings
        .host_key
        .public_key()
        .fingerprint(russh::keys::HashAlg::Sha256)
        .to_string();
    let server = DirectServer::start(&home.0, settings).await;
    let chat_example = example("chat");
    let mut remote = ChildProgram::start(
        "chat serve",
        &chat_example,
        &["serve", "--local", "--home", home.arg()],
    );
    remote.wait_for("serving on").await;

    let port = server.port().to_string();
    let mut client = ChildProgram::start(
        "chat-direct",
        &chat_direct(),
        &[
            "127.0.0.1",
            "ana",
            "--port",
            &port,
            "--folder",
            folder.arg(),
        ],
    );
    client.wait_for(">> ~/.ssh/authorized_keys").await;
    client
        .wait_for(&format!("the host's key is {fingerprint}"))
        .await;
    client.say("yes").await;
    client.wait_for("the host didn't take the key").await;
    client.say("secret").await;
    chat(remote, client).await;

    let key = folder.0.join("key");
    let mode = std::fs::metadata(&key).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let tried: Vec<Method> = server
        .log()
        .attempts
        .into_iter()
        .map(|(_, method)| method)
        .collect();
    assert_eq!(
        tried,
        [
            Method::None,
            Method::PublicKey,
            Method::None,
            Method::PublicKey,
            Method::Password
        ],
        "the key, then on the second connection the password"
    );
}

#[tokio::test]
async fn chat_through_a_library() {
    let home = Home::new();
    let chat_example = example("chat-lib");
    let library = chat_library();
    let mut remote = ChildProgram::start(
        "chat-lib say",
        &chat_example,
        &["say", "--local", "--home", home.arg()],
    );
    remote.wait_for("chatting through").await;
    let client = ChildProgram::start(
        "chat-lib",
        &chat_example,
        &[
            "--local",
            "--home",
            home.arg(),
            "--library",
            library.to_str().unwrap(),
        ],
    );
    chat(remote, client).await;
}
