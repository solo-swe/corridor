//! The acceptance scenarios of `docs/acceptance.md` that run in containers (`tests/compose/`): the example apps run as
//! a person runs them, the client in this container over the system's `ssh` (or corridor's own SSH client) to a Linux
//! server on a network of its own, whose remote sides this test starts over a separate `ssh`, as the person at the
//! server would in a terminal. Each test is a scenario, named by its section (`s2_1_…` is 2.1). It prints `NOTE …` lines
//! for what the scenario asks to note, which the run's report keeps.
//!
//! They run only where `CORRIDOR_ACCEPTANCE` names the server's SSH destination (`tests/compose/inside.sh`), with
//! `CORRIDOR_ACCEPTANCE_BUILT` the folder of the examples' builds, which the server sees at the same path; elsewhere
//! each test returns at once. One at a time: they share the server.

#![cfg(target_os = "linux")]

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::MutexGuard;

/// How long a step waits for what it expects, unless it says otherwise.
const LIMIT: Duration = Duration::from_secs(60);

/// How long a lost link may take to be noticed: the keep-alives give 45 to 60 s.
const NOTICED: Duration = Duration::from_secs(90);

/// How often the remote side says its line again until the client shows it: until the client's subscription is open,
/// what the remote side types reaches no one.
const AGAIN: Duration = Duration::from_millis(300);

/// corridor's version, which names the bridge's file and shows when connected.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The scenarios share the server: one at a time.
static SERVER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A note for the run's report.
fn note(text: &str) {
    println!("NOTE {text}");
}

/// A program running with its input and output piped: its standard output and error kept together, line by line (a
/// carriage return ends a line too, for a progress line).
struct Program {
    name: String,
    child: Child,
    input: Option<ChildStdin>,
    lines: Arc<Mutex<Vec<(Duration, String)>>>,
    started: Instant,
}

impl Program {
    fn start(name: &str, program: impl AsRef<OsStr>, args: &[&str]) -> Self {
        let mut child = Command::new(program.as_ref())
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap_or_else(|error| panic!("starting {name}: {error}"));
        let started = Instant::now();
        let lines = Arc::new(Mutex::new(Vec::new()));
        keep(child.stdout.take().unwrap(), Arc::clone(&lines), started);
        keep(child.stderr.take().unwrap(), Arc::clone(&lines), started);
        Self {
            name: name.to_owned(),
            input: child.stdin.take(),
            child,
            lines,
            started,
        }
    }

    async fn say(&mut self, line: &str) {
        let input = self.input.as_mut().expect("its input is open");
        input
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
        input.flush().await.unwrap();
    }

    /// How many lines it has printed.
    fn len(&self) -> usize {
        self.lines.lock().unwrap().len()
    }

    /// The first line from the `from`th on that contains `wanted`.
    fn find(&self, from: usize, wanted: &str) -> Option<String> {
        self.lines
            .lock()
            .unwrap()
            .iter()
            .skip(from)
            .find(|(_, line)| line.contains(wanted))
            .map(|(_, line)| line.clone())
    }

    fn has(&self, wanted: &str) -> bool {
        self.find(0, wanted).is_some()
    }

    fn count(&self, wanted: &str) -> usize {
        self.lines
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, line)| line.contains(wanted))
            .count()
    }

    /// Waits until a line contains `wanted`, and gives it.
    async fn wait_for(&mut self, wanted: &str) -> String {
        self.wait_from(0, wanted, LIMIT).await
    }

    /// Waits up to `limit` until a line from the `from`th on contains `wanted`, and gives it.
    async fn wait_from(&mut self, from: usize, wanted: &str, limit: Duration) -> String {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(line) = self.find(from, wanted) {
                return line;
            }
            if let Ok(Some(status)) = self.child.try_wait() {
                // What it printed last may still be on its way.
                tokio::time::sleep(Duration::from_millis(200)).await;
                if let Some(line) = self.find(from, wanted) {
                    return line;
                }
                panic!("{} ended ({status}) before printing {wanted:?}", self.name);
            }
            assert!(
                Instant::now() < deadline,
                "{} printed no {wanted:?} in {limit:?}",
                self.name
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Checks that no line from the `from`th on contains `unwanted` while `time` passes.
    async fn never(&self, from: usize, unwanted: &str, time: Duration) {
        tokio::time::sleep(time).await;
        if let Some(line) = self.find(from, unwanted) {
            panic!("{} printed {line:?}", self.name);
        }
    }

    /// Waits up to `limit` for it to end by itself.
    async fn finish(&mut self, limit: Duration) -> ExitStatus {
        let status = tokio::time::timeout(limit, self.child.wait())
            .await
            .unwrap_or_else(|_| panic!("{} didn't end in {limit:?}", self.name))
            .unwrap();
        // The last of its output.
        tokio::time::sleep(Duration::from_millis(200)).await;
        status
    }

    /// Ctrl-D: ends its input, and waits for it to end.
    async fn quit(&mut self) {
        self.input = None;
        self.finish(LIMIT).await;
    }

    fn transcript(&self) -> String {
        use std::fmt::Write;

        let mut text = String::new();
        for (at, line) in self.lines.lock().unwrap().iter() {
            let _ = writeln!(text, "[{:7.2}s] {line}", at.as_secs_f64());
        }
        text
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!(
                "--- {}'s output, from its start {:.1}s ago:\n{}",
                self.name,
                self.started.elapsed().as_secs_f64(),
                self.transcript()
            );
        }
    }
}

/// Keeps what `from` prints in `lines`.
fn keep(
    from: impl AsyncRead + Unpin + Send + 'static,
    lines: Arc<Mutex<Vec<(Duration, String)>>>,
    started: Instant,
) {
    tokio::spawn(async move {
        let mut from = from;
        let mut piece = [0_u8; 4096];
        // What came after the last line's end.
        let mut pending = Vec::new();
        loop {
            let n = from.read(&mut piece).await.unwrap_or(0);
            if n > 0 {
                pending.extend_from_slice(&piece[..n]);
            }
            let mut kept = lines.lock().unwrap();
            while let Some(end) = pending.iter().position(|&b| b == b'\n' || b == b'\r') {
                let line: Vec<u8> = pending.drain(..=end).collect();
                let line = String::from_utf8_lossy(&line[..end]).into_owned();
                if !line.trim().is_empty() {
                    kept.push((started.elapsed(), line));
                }
            }
            if n == 0 {
                let line = String::from_utf8_lossy(&pending).into_owned();
                if !line.trim().is_empty() {
                    kept.push((started.elapsed(), line));
                }
                return;
            }
        }
    });
}

/// A folder of this container's own, deleted when dropped.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "corridor-acceptance-{}-{}",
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

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The server, its user, and the examples' builds; held by one scenario at a time.
struct Server {
    /// The SSH destination, `user@host`.
    destination: String,
    host: String,
    user: String,
    password: String,
    built: PathBuf,
    _turn: MutexGuard<'static, ()>,
}

/// The server, made fresh for a scenario; `None` outside the acceptance run.
async fn server() -> Option<Server> {
    let Ok(destination) = std::env::var("CORRIDOR_ACCEPTANCE") else {
        eprintln!("no acceptance server (CORRIDOR_ACCEPTANCE): skipped");
        return None;
    };
    let (user, host) = destination
        .split_once('@')
        .expect("CORRIDOR_ACCEPTANCE is user@host");
    let server = Server {
        user: user.to_owned(),
        host: host.to_owned(),
        password: std::env::var("CORRIDOR_ACCEPTANCE_PASSWORD").unwrap_or_default(),
        built: std::env::var_os("CORRIDOR_ACCEPTANCE_BUILT")
            .map(PathBuf::from)
            .expect("CORRIDOR_ACCEPTANCE_BUILT names the examples' builds"),
        destination: destination.clone(),
        _turn: SERVER.lock().await,
    };
    server.fresh().await;
    Some(server)
}

/// Runs `program` here, which must succeed; its output.
async fn here(program: &str, args: &[&str]) -> String {
    let output = Command::new(program).args(args).output().await.unwrap();
    assert!(
        output.status.success(),
        "{program} {args:?}: {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

impl Server {
    /// The `ssh` this test controls the server with, apart from what is tested: it trusts any host key, so a scenario
    /// that changes the server's keys still reaches it.
    fn control(&self) -> Command {
        let mut command = Command::new("ssh");
        command.args([
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=no",
            "-o",
            "UserKnownHostsFile=/dev/null",
            "-o",
            "LogLevel=ERROR",
            "-o",
            "ConnectTimeout=10",
            &self.destination,
        ]);
        command
    }

    /// Runs `script` with `bash` on the server, whatever the user's login shell; its output and whether it succeeded.
    async fn try_run(&self, script: &str) -> (bool, String) {
        let mut child = self
            .control()
            .args(["exec", "bash", "-s"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        input.write_all(script.as_bytes()).await.unwrap();
        drop(input);
        let output = tokio::time::timeout(LIMIT, child.wait_with_output())
            .await
            .unwrap_or_else(|_| panic!("the server didn't run {script:?} in {LIMIT:?}"))
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout).into_owned()
            + &String::from_utf8_lossy(&output.stderr);
        (output.status.success(), text)
    }

    /// Runs `script` on the server, which must succeed; its output, without a login shell's greeting.
    async fn run(&self, script: &str) -> String {
        let (ok, output) = self.try_run(script).await;
        assert!(ok, "the server failed {script:?}: {output}");
        output
            .lines()
            .filter(|line| !line.contains("welcome to S"))
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_owned()
    }

    /// Starts `command` on the server, as its person does in a terminal of their own.
    fn remote(&self, name: &str, command: &str) -> Program {
        let mut args: Vec<String> = [
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=no",
            "-o",
            "UserKnownHostsFile=/dev/null",
            "-o",
            "LogLevel=ERROR",
        ]
        .map(str::to_owned)
        .to_vec();
        args.push(self.destination.clone());
        args.push(command.to_owned());
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        Program::start(name, "ssh", &args)
    }

    /// Starts an example's client here.
    fn client(&self, example: &str, args: &[&str]) -> Program {
        Program::start(example, self.built.join("examples").join(example), args)
    }

    /// The client of `chat` (or another chat) to the server.
    fn chat(&self, example: &str) -> Program {
        self.client(example, &[&self.destination])
    }

    /// No example's process and no bridge on the server, the user's shell and files as new, no slowed link and no
    /// cut one, the server's host key known here, and the examples' builds copied where the scenarios run them.
    async fn fresh(&self) {
        self.cut(false).await;
        let built = self.built.display();
        self.run(&format!(
            "pkill -KILL -u \"$USER\" -f '[c]orridor/bridge-|[b]in/chat|[b]in/fetch|[h]ttp.server|[n]c -l' || true
            sudo -n chsh -s /bin/bash \"$USER\"
            sudo -n tc qdisc del dev eth0 root 2>/dev/null || true
            cp /etc/skel/.bashrc /etc/skel/.profile ~/
            rm -rf ~/.local ~/.config ~/bin ~/big.bin ~/.ssh
            mkdir -p ~/bin ~/.local/bin ~/.local/lib
            cp {built}/examples/chat {built}/examples/chat-tcp {built}/examples/chat-cli {built}/examples/chat-lib \\
                {built}/examples/fetch ~/bin/
            cp {built}/examples/chat-cli ~/.local/bin/chat-cli
            cp {built}/libcorridor_example_chat_library.so ~/.local/lib/libchat.so"
        ))
        .await;
        self.learn_host_key().await;
    }

    /// Cuts this machine's link to the server, both ways, or restores it.
    async fn cut(&self, cut: bool) {
        let address = tokio::net::lookup_host((self.host.as_str(), 22))
            .await
            .unwrap()
            .next()
            .unwrap()
            .ip()
            .to_string();
        for (chain, side) in [("OUTPUT", "-d"), ("INPUT", "-s")] {
            let rule = [chain, side, address.as_str(), "-j", "DROP"];
            let present = Command::new("sudo")
                .args(["-n", "iptables", "-C"])
                .args(rule)
                .stderr(Stdio::null())
                .status()
                .await
                .unwrap()
                .success();
            if present != cut {
                here(
                    "sudo",
                    &[
                        &["-n", "iptables", if cut { "-I" } else { "-D" }][..],
                        &rule[..],
                    ]
                    .concat(),
                )
                .await;
            }
        }
    }

    /// The server's host key's fingerprint, as `ssh-keygen -l` prints it.
    async fn fingerprint(&self) -> String {
        let scanned = here(
            "sh",
            &[
                "-c",
                &format!(
                    "ssh-keyscan -t ed25519 {} 2>/dev/null | ssh-keygen -lf -",
                    self.host
                ),
            ],
        )
        .await;
        scanned
            .split_whitespace()
            .nth(1)
            .expect("ssh-keyscan found the key")
            .to_owned()
    }

    /// Forgets the server's host key in this user's `~/.ssh/known_hosts`.
    async fn forget_host_key(&self) {
        let _ = Command::new("ssh-keygen")
            .args(["-R", &self.host])
            .output()
            .await;
    }

    /// Writes the server's current host key in this user's `~/.ssh/known_hosts`, as `ssh` asks a user to accept it.
    async fn learn_host_key(&self) {
        self.forget_host_key().await;
        let scanned = here("ssh-keyscan", &["-t", "ed25519", &self.host]).await;
        let known = known_hosts();
        let mut text = std::fs::read_to_string(&known).unwrap_or_default();
        text.push_str(&scanned);
        std::fs::write(&known, text).unwrap();
    }

    /// New host keys on the server, its sshd restarted with them; returns once it answers with the new one.
    async fn change_host_keys(&self) {
        let before = self.fingerprint().await;
        self.run("sudo -n sh -c 'rm -f /etc/ssh/ssh_host_* && ssh-keygen -q -A && kill -HUP 1'")
            .await;
        let deadline = Instant::now() + LIMIT;
        while self.fingerprint().await == before {
            assert!(Instant::now() < deadline, "the host key never changed");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// How many bridges run on the server.
    async fn bridges(&self) -> usize {
        self.run("pgrep -c -u \"$USER\" -f '[c]orridor/bridge-' || true")
            .await
            .parse()
            .unwrap()
    }

    /// Waits up to `limit` until `count` bridges run on the server.
    async fn wait_bridges(&self, count: usize, limit: Duration) {
        let deadline = Instant::now() + limit;
        loop {
            let running = self.bridges().await;
            if running == count {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{running} bridges run on the server after {limit:?}, not {count}"
            );
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// Waits until something listens on the server's loopback TCP port `port`.
    async fn wait_listening(&self, port: u16) {
        let deadline = Instant::now() + LIMIT;
        while self
            .run(&format!("ss -Hltn 'sport = :{port}'"))
            .await
            .is_empty()
        {
            assert!(Instant::now() < deadline, "nothing listens on {port}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// The line a chat client shows once connected to the server.
    fn connected(&self) -> String {
        format!(
            "-- connected to {}@{} ({} {}, bridge {VERSION})",
            self.user,
            self.host,
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    }

    /// A 64 MiB file of random bytes on the server, `~/big.bin`; its SHA-256.
    async fn big_file(&self) -> String {
        let summed = self
            .run("head -c 67108864 /dev/urandom > ~/big.bin && sha256sum ~/big.bin")
            .await;
        summed.split_whitespace().next().unwrap().to_owned()
    }
}

/// This user's `~/.ssh/known_hosts`.
fn known_hosts() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap()).join(".ssh/known_hosts")
}

/// One message each way between `remote`, the person on the remote side, and `client`, tagged so each is new; the
/// round trip of its ACK.
async fn chat_both_ways(remote: &mut Program, client: &mut Program, tag: &str) -> String {
    let from = client.len();
    client.say(&format!("hello from the client ({tag})")).await;
    let acked = client.wait_from(from, "✓", LIMIT).await;
    remote
        .wait_for(&format!("them: hello from the client ({tag})"))
        .await;
    let wanted = format!("them: hello from the remote ({tag})");
    let shown = tokio::time::timeout(LIMIT, async {
        while !client.has(&wanted) {
            remote.say(&format!("hello from the remote ({tag})")).await;
            tokio::time::sleep(AGAIN).await;
        }
    })
    .await;
    assert!(
        shown.is_ok(),
        "the client never showed the remote side's message ({tag})"
    );
    acked
}

/// The SHA-256 of a file here.
async fn sha256(path: &Path) -> String {
    here("sha256sum", &[path.to_str().unwrap()])
        .await
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned()
}

/// The last progress line `fetch` printed: `… MiB, … MiB/s`.
fn rate(fetch: &Program) -> String {
    fetch
        .lines
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|(_, line)| line.contains("MiB/s"))
        .map(|(_, line)| line.trim().to_owned())
        .unwrap_or_default()
}

// 2. The first connection, over the system's `ssh`.

#[tokio::test]
async fn s2_1_a_fresh_linux_server() {
    let Some(server) = server().await else { return };
    let started = Instant::now();
    let mut client = server.chat("chat");
    client.wait_for("-- installing the bridge").await;
    client
        .wait_for("-- not connected (the app's remote side isn't available")
        .await;
    note(&format!(
        "the install, to the first attempt: {:.1} s",
        started.elapsed().as_secs_f64()
    ));
    let from = client.len();
    client.say("hello").await;
    client
        .wait_from(from, "✗ the app's remote side isn't available", LIMIT)
        .await;

    let mut serve = server.remote("chat serve", "exec ~/bin/chat serve");
    serve.wait_for("serving on").await;
    client.say("/retry").await;
    client.wait_for(&server.connected()).await;
    let acked = chat_both_ways(&mut serve, &mut client, "2.1").await;
    note(&format!("the first ACK: {acked}"));

    assert_eq!(
        server.run("stat -c %a ~/.local/share/corridor").await,
        "700"
    );
    assert_eq!(
        server.run("ls -A ~/.local/share/corridor").await,
        format!("bridge-{VERSION}")
    );
    assert_eq!(
        server
            .run(&format!(
                "stat -c %a ~/.local/share/corridor/bridge-{VERSION}"
            ))
            .await,
        "700"
    );
    assert_eq!(server.bridges().await, 1);

    client.quit().await;
    server.wait_bridges(0, Duration::from_secs(5)).await;

    let mut again = server.chat("chat");
    again.wait_for(&server.connected()).await;
    assert!(
        !again.has("installing"),
        "the second connect installed again"
    );
    let listening = server.run("ss -Hltn").await;
    for line in listening.lines() {
        let local = line.split_whitespace().nth(3).unwrap_or_default();
        // 127.0.0.11 is Docker's own DNS server, in every container.
        assert!(
            local.ends_with(":22") || local.starts_with("127.0.0.11:"),
            "a port other than sshd's listens: {line}"
        );
    }
}

#[tokio::test]
async fn s2_7_a_login_shell_that_prints_or_isnt_posix() {
    let Some(server) = server().await else { return };
    server
        .run(
            "for file in ~/.bashrc ~/.profile; do
                { echo 'echo \"welcome to S\"'; cat \"$file\"; } > \"$file.new\" && mv \"$file.new\" \"$file\"
            done",
        )
        .await;
    let mut serve = server.remote("chat serve", "exec ~/bin/chat serve");
    serve.wait_for("serving on").await;
    let mut client = server.chat("chat");
    client.wait_for(&server.connected()).await;
    chat_both_ways(&mut serve, &mut client, "noisy bash").await;
    assert!(!client.has("welcome"), "the greeting reached the chat");
    client.quit().await;
    drop(serve);

    server
        .run(
            "pkill -u \"$USER\" -f '[b]in/chat serve' || true
            sudo -n chsh -s /usr/bin/fish \"$USER\"
            mkdir -p ~/.config/fish
            echo 'echo \"welcome to S\"' > ~/.config/fish/config.fish
            rm -rf ~/.local/share/corridor",
        )
        .await;
    let mut serve = server.remote("chat serve", "exec ~/bin/chat serve");
    serve.wait_for("serving on").await;
    let mut client = server.chat("chat");
    client.wait_for("-- installing the bridge").await;
    client.wait_for(&server.connected()).await;
    chat_both_ways(&mut serve, &mut client, "fish").await;
    assert!(!client.has("welcome"), "the greeting reached the chat");
}

#[tokio::test]
async fn s2_8_hosts_that_should_be_refused() {
    let Some(server) = server().await else { return };
    // 1. An unknown host.
    server.forget_host_key().await;
    let fingerprint = server.fingerprint().await;
    let mut client = server.chat("chat");
    let failed = client
        .wait_for("-- failed: the remote's host key isn't known yet")
        .await;
    assert!(
        failed.contains(&fingerprint),
        "{failed:?} doesn't give the server's fingerprint, {fingerprint}"
    );
    client
        .never(0, "reconnecting", Duration::from_secs(5))
        .await;
    assert_eq!(
        server
            .run("ls -A ~/.local/share/corridor 2>/dev/null || true")
            .await,
        "",
        "something ran on the server"
    );

    // 2. Known again.
    server.learn_host_key().await;
    let mut serve = server.remote("chat serve", "exec ~/bin/chat serve");
    serve.wait_for("serving on").await;
    client.say("/retry").await;
    client.wait_for(&server.connected()).await;

    // 3. A changed key.
    let known = std::fs::read_to_string(known_hosts()).unwrap();
    server.change_host_keys().await;
    // A restarted sshd keeps the sessions it has: ending the bridge makes the client connect again.
    let from = client.len();
    server
        .run("pkill -u \"$USER\" -f '[c]orridor/bridge-' || true")
        .await;
    client
        .wait_from(from, "-- failed: the remote's host key changed", NOTICED)
        .await;
    let from = client.len();
    client.say("/retry").await;
    client
        .wait_from(from, "-- failed: the remote's host key changed", LIMIT)
        .await;
    assert_eq!(
        std::fs::read_to_string(known_hosts()).unwrap(),
        known,
        "known_hosts changed"
    );
    client.quit().await;

    // 4. A password-only account.
    server.learn_host_key().await;
    let mut other = server.client("chat", &[&format!("pat@{}", server.host)]);
    other.wait_for("-- failed: the login was refused").await;
}

// 3. Direct SSH from a desktop.

/// `chat-direct` to the server for the first time, from `folder`: the host's key trusted, then the password.
async fn direct_first_time(server: &Server, folder: &Folder) -> (Program, String) {
    let mut client = server.client(
        "chat-direct",
        &[&server.host, &server.user, "--folder", folder.arg()],
    );
    let command = client.wait_for(">> ~/.ssh/authorized_keys").await;
    let fingerprint = server.fingerprint().await;
    client
        .wait_for(&format!("-- the host's key is {fingerprint}"))
        .await;
    client.say("yes").await;
    client.wait_for("-- the host didn't take the key").await;
    client.say(&server.password).await;
    client.wait_for(&server.connected()).await;
    (client, command.trim().to_owned())
}

#[tokio::test]
async fn s3_1_direct_ssh_key_fingerprint_and_password() {
    use std::os::unix::fs::PermissionsExt;

    let Some(server) = server().await else { return };
    let mut serve = server.remote("chat serve", "exec ~/bin/chat serve");
    serve.wait_for("serving on").await;
    let folder = Folder::new();
    let started = Instant::now();
    let (mut client, command) = direct_first_time(&server, &folder).await;
    note(&format!(
        "the first connection, its questions answered: {:.1} s",
        started.elapsed().as_secs_f64()
    ));
    chat_both_ways(&mut serve, &mut client, "3.1").await;
    client.quit().await;

    server.run(&command).await;
    let mut again = server.client(
        "chat-direct",
        &[&server.host, &server.user, "--folder", folder.arg()],
    );
    again.wait_for(&server.connected()).await;
    assert!(
        !again.has("the host's key is") && !again.has("didn't take the key"),
        "the second run asked again"
    );
    chat_both_ways(&mut serve, &mut again, "3.1 again").await;

    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&folder.0.join("key")), 0o600);
    let known = folder.0.join("corridor/known_hosts");
    assert_eq!(mode(&known), 0o600);
    assert_eq!(std::fs::read_to_string(&known).unwrap().lines().count(), 1);
    let found = Command::new("grep")
        .args(["-r", "-F", "-q", &server.password, folder.arg()])
        .status()
        .await
        .unwrap();
    assert!(
        !found.success(),
        "the password was written in the client's folder"
    );
}

#[tokio::test]
async fn s3_2_a_changed_host_key_is_a_hard_stop() {
    let Some(server) = server().await else { return };
    let mut serve = server.remote("chat serve", "exec ~/bin/chat serve");
    serve.wait_for("serving on").await;
    let folder = Folder::new();
    let (mut client, _) = direct_first_time(&server, &folder).await;
    client.quit().await;

    let known = folder.0.join("corridor/known_hosts");
    let pinned = std::fs::read_to_string(&known).unwrap();
    server.change_host_keys().await;
    let mut client = server.client(
        "chat-direct",
        &[&server.host, &server.user, "--folder", folder.arg()],
    );
    client
        .wait_for("-- failed: the remote's host key changed")
        .await;
    let from = client.len();
    client.say("/retry").await;
    client
        .wait_from(from, "-- failed: the remote's host key changed", LIMIT)
        .await;
    assert!(
        !client.has("the host's key is"),
        "it asked about the new key"
    );
    assert_eq!(std::fs::read_to_string(&known).unwrap(), pinned);
}

// 6. A connection that drops.

#[tokio::test]
async fn s6_1_the_network_goes_and_comes_back() {
    let Some(server) = server().await else { return };
    let mut serve = server.remote("chat serve", "exec ~/bin/chat serve");
    serve.wait_for("serving on").await;
    let mut client = server.chat("chat");
    client.wait_for(&server.connected()).await;
    chat_both_ways(&mut serve, &mut client, "before").await;

    let from = client.len();
    server.cut(true).await;
    let cut = Instant::now();
    let lost = client.wait_from(from, "-- not connected (", NOTICED).await;
    assert!(lost.contains("reconnecting (attempt 1)"), "{lost:?}");
    note(&format!(
        "the cut noticed after {:.1} s: {lost}",
        cut.elapsed().as_secs_f64()
    ));
    let typed = client.len();
    client.say("sent while cut").await;
    client.wait_from(typed, "✗ ", NOTICED).await;

    server.cut(false).await;
    let back = Instant::now();
    client.say("/retry").await;
    client.wait_from(from, "-- connected", LIMIT).await;
    note(&format!(
        "connected again {:.1} s after the link came back",
        back.elapsed().as_secs_f64()
    ));
    client
        .wait_from(from, "(reconnected; messages may have been missed)", LIMIT)
        .await;
    chat_both_ways(&mut serve, &mut client, "after").await;
    assert_eq!(client.count("(reconnected;"), 1);

    let from = client.len();
    client.say("/offline").await;
    client
        .wait_from(from, "-- offline; /retry to connect", LIMIT)
        .await;
    // The bridge of the connection that was cut ends once the server hears the client's side closed, which TCP
    // retries after the link is back.
    server.wait_bridges(0, Duration::from_secs(180)).await;
    client.say("/retry").await;
    client.wait_from(from, "-- connected", LIMIT).await;
}

#[tokio::test]
async fn s6_2_the_remote_side_stops_and_starts() {
    let Some(server) = server().await else { return };
    let mut serve = server.remote("chat serve", "exec ~/bin/chat serve");
    serve.wait_for("serving on").await;
    let mut client = server.chat("chat");
    client.wait_for(&server.connected()).await;
    chat_both_ways(&mut serve, &mut client, "first").await;

    // 1. The remote side stops.
    let from = client.len();
    drop(serve);
    server
        .run("pkill -u \"$USER\" -f '[b]in/chat serve' || true")
        .await;
    let lost = client.wait_from(from, "-- not connected (", NOTICED).await;
    note(&format!("the remote side stopped: {lost}"));
    assert!(
        lost.contains("remote side"),
        "{lost:?} doesn't name the remote side"
    );

    // 2. It starts again.
    let mut serve = server.remote("chat serve", "exec ~/bin/chat serve");
    serve.wait_for("serving on").await;
    client.wait_from(from, "-- connected", LIMIT).await;
    chat_both_ways(&mut serve, &mut client, "second").await;

    // 3. The bridge is killed.
    let from = client.len();
    server
        .run("pkill -u \"$USER\" -f '[c]orridor/bridge-'")
        .await;
    let lost = client.wait_from(from, "-- not connected (", NOTICED).await;
    note(&format!("the bridge killed: {lost}"));
    assert!(
        lost.contains("bridge ended"),
        "{lost:?} doesn't say the bridge ended"
    );
    client.wait_from(from, "-- connected", LIMIT).await;
    chat_both_ways(&mut serve, &mut client, "third").await;
}

// 7. Each endpoint kind.

#[tokio::test]
async fn s7_1_a_tcp_port() {
    let Some(server) = server().await else { return };
    let mut serve = server.remote("chat-tcp serve", "exec ~/bin/chat-tcp serve");
    serve.wait_for("serving on").await;
    let mut client = server.chat("chat-tcp");
    client.wait_for(&server.connected()).await;
    chat_both_ways(&mut serve, &mut client, "7.1").await;
    let reached = Command::new("nc")
        .args(["-z", "-w", "3", &server.host, "47341"])
        .status()
        .await
        .unwrap();
    assert!(!reached.success(), "the port answers from another machine");
    client.quit().await;
    server.wait_bridges(0, Duration::from_secs(5)).await;
}

#[tokio::test]
async fn s7_2_a_command() {
    let Some(server) = server().await else { return };
    let mut say = server.remote("chat-cli say", "exec ~/bin/chat-cli say");
    say.wait_for("chatting through").await;
    let mut client = server.chat("chat-cli");
    client.wait_for(&server.connected()).await;
    chat_both_ways(&mut say, &mut client, "7.2").await;

    drop(say);
    server
        .run("pkill -u \"$USER\" -f '[b]in/chat-cli say' || true")
        .await;
    let from = client.len();
    client.say("sent with no one saying").await;
    client.wait_from(from, "✓", LIMIT).await;
    assert!(
        server
            .run("tail -n 5 ~/.local/share/chat/inbox")
            .await
            .contains("sent with no one saying"),
        "the message isn't in the inbox"
    );

    client.quit().await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while server
        .run("pgrep -c -u \"$USER\" -f '[c]hat-cli endpoint subscribe' || true")
        .await
        != "0"
    {
        assert!(
            Instant::now() < deadline,
            "the subscription's command outlived the client"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    server.wait_bridges(0, Duration::from_secs(5)).await;

    server.run("rm ~/.local/bin/chat-cli").await;
    let mut client = server.chat("chat-cli");
    let unavailable = client
        .wait_for("the app's remote side isn't available")
        .await;
    assert!(
        unavailable.contains("chat-cli"),
        "{unavailable:?} doesn't name the command"
    );
}

#[tokio::test]
async fn s7_3_a_library() {
    let Some(server) = server().await else { return };
    let mut say = server.remote("chat-lib say", "exec ~/bin/chat-lib say");
    say.wait_for("chatting through").await;
    let mut client = server.chat("chat-lib");
    client.wait_for(&server.connected()).await;
    chat_both_ways(&mut say, &mut client, "7.3").await;
    client.quit().await;
    server.wait_bridges(0, Duration::from_secs(5)).await;
}

// 8. The wrong thing at the endpoint.

#[tokio::test]
async fn s8_3_another_app_at_the_endpoint() {
    let Some(server) = server().await else { return };
    let mut serve = server.remote("fetch serve", "exec ~/bin/fetch serve");
    serve.wait_for("serving").await;
    server
        .run("mkdir -p ~/.local/share/chat && ln -sf ~/.local/share/fetch/fetch.sock ~/.local/share/chat/chat.sock")
        .await;
    let mut client = server.chat("chat");
    let failed = client
        .wait_for(
            "-- failed: the Unix socket ~/.local/share/chat/chat.sock is the app fetch, not chat",
        )
        .await;
    assert!(failed.contains("check the endpoint"), "{failed:?}");
    client
        .never(0, "reconnecting", Duration::from_secs(3))
        .await;
}

#[tokio::test]
async fn s8_4_something_that_isnt_corridor() {
    let Some(server) = server().await else { return };
    // 2. A server that writes first.
    let writes = server.remote("nc", "exec nc -l 127.0.0.1 47341 < /etc/hostname");
    server.wait_listening(47341).await;
    let mut client = server.chat("chat-tcp");
    client
        .wait_for("-- failed: the loopback TCP port 47341 doesn't speak corridor")
        .await;
    client.quit().await;
    drop(writes);
    server.run("pkill -u \"$USER\" -f '[n]c -l' || true").await;

    // 3. A file that isn't a library.
    server.run("cp /etc/hostname ~/.local/lib/libchat.so").await;
    let mut client = server.chat("chat-lib");
    let failed = client
        .wait_for("-- failed: the library ~/.local/lib/libchat.so doesn't speak corridor")
        .await;
    assert!(failed.contains("check the endpoint"), "{failed:?}");
    client
        .never(0, "reconnecting", Duration::from_secs(3))
        .await;
    client.quit().await;

    // 1, last: a server that waits, and never answers what it reads (it waits for an HTTP request's line end).
    let _waits = server.remote(
        "http.server",
        "exec python3 -u -m http.server 47341 --bind 127.0.0.1",
    );
    server.wait_listening(47341).await;
    let mut client = server.chat("chat-tcp");
    client
        .wait_for("-- waiting for the app's remote side; /offline to stop")
        .await;
    let started = Instant::now();
    let lost = client
        .wait_from(
            0,
            "-- not connected (the app's remote side didn't answer: the loopback TCP port 47341 took the \
             connection and sent nothing in 15 s); reconnecting (attempt 1)",
            NOTICED,
        )
        .await;
    note(&format!(
        "no answer said after {:.1} s: {lost}",
        started.elapsed().as_secs_f64()
    ));
    assert!(
        !client.has("doesn't speak corridor"),
        "silence isn't taken for something else"
    );
    // The next attempt waits again; the user stops it.
    let from = client.len();
    client
        .wait_from(from, "-- waiting for the app's remote side", NOTICED)
        .await;
    let from = client.len();
    client.say("/offline").await;
    client
        .wait_from(from, "-- offline", Duration::from_secs(5))
        .await;
}

// 9. Bulk data, a slow link, and sharing a remote.

#[tokio::test]
async fn s9_1_a_large_download() {
    let Some(server) = server().await else { return };
    let sum = server.big_file().await;
    let mut serve = server.remote("fetch serve", "exec ~/bin/fetch serve");
    serve.wait_for("serving").await;
    let folder = Folder::new();
    let local = folder.0.join("big.bin");

    let started = Instant::now();
    let copied = Command::new("scp")
        .args(["-q", "-o", "BatchMode=yes"])
        .arg(format!("{}:big.bin", server.destination))
        .arg(folder.0.join("big.scp"))
        .status()
        .await
        .unwrap();
    assert!(copied.success());
    note(&format!(
        "scp: 64 MiB in {:.2} s",
        started.elapsed().as_secs_f64()
    ));

    let mut fetch = server.client(
        "fetch",
        &[
            &server.destination,
            "get",
            "big.bin",
            local.to_str().unwrap(),
        ],
    );
    let status = fetch.finish(Duration::from_secs(300)).await;
    assert!(status.success(), "fetch failed: {status}");
    assert_eq!(sha256(&local).await, sum, "the file arrived changed");
    note(&format!("corridor: {}", rate(&fetch)));
}

#[tokio::test]
async fn s9_3_the_link_drops_mid_download() {
    let Some(server) = server().await else { return };
    let sum = server.big_file().await;
    let mut serve = server.remote("fetch serve", "exec ~/bin/fetch serve");
    serve.wait_for("serving").await;
    // 64 MiB at 16 Mbit/s take about 32 s: time to cut the link at a quarter or so.
    server
        .run("sudo -n tc qdisc add dev eth0 root tbf rate 16mbit burst 64kb latency 500ms")
        .await;
    let folder = Folder::new();
    let local = folder.0.join("big.bin");
    let mut fetch = server.client(
        "fetch",
        &[
            &server.destination,
            "get",
            "big.bin",
            local.to_str().unwrap(),
        ],
    );
    fetch.wait_for("MiB/s").await;
    tokio::time::sleep(Duration::from_secs(6)).await;
    server.cut(true).await;
    let cut = Instant::now();
    let lost = fetch.wait_from(0, "link lost (", NOTICED).await;
    note(&format!(
        "the cut noticed after {:.1} s: {lost}",
        cut.elapsed().as_secs_f64()
    ));
    fetch
        .wait_from(
            0,
            "the link dropped during the download, and corridor doesn't resend on its own: run get again",
            LIMIT,
        )
        .await;
    let status = fetch.finish(LIMIT).await;
    assert!(!status.success());
    let left: Vec<_> = std::fs::read_dir(&folder.0).unwrap().collect();
    assert!(left.is_empty(), "the download left {left:?}");

    server.cut(false).await;
    server.run("sudo -n tc qdisc del dev eth0 root").await;
    server.wait_bridges(0, Duration::from_secs(180)).await;
    let mut fetch = server.client(
        "fetch",
        &[
            &server.destination,
            "get",
            "big.bin",
            local.to_str().unwrap(),
        ],
    );
    let status = fetch.finish(Duration::from_secs(300)).await;
    assert!(status.success(), "fetch failed: {status}");
    assert_eq!(sha256(&local).await, sum, "the file arrived changed");
}

#[tokio::test]
async fn s9_4_two_apps_one_bridge() {
    let Some(server) = server().await else { return };
    let mut serve = server.remote("chat serve", "exec ~/bin/chat serve");
    serve.wait_for("serving on").await;
    let mut files = server.remote("fetch serve", "exec ~/bin/fetch serve");
    files.wait_for("serving").await;

    let mut chat = server.chat("chat");
    chat.wait_for("-- installing the bridge").await;
    chat.wait_for(&server.connected()).await;
    let mut fetch = server.client("fetch", &[&server.destination, "ls"]);
    let status = fetch.finish(LIMIT).await;
    assert!(status.success(), "fetch ls failed: {status}");
    assert!(fetch.has("bin/"), "the listing lacks bin/");
    assert!(!fetch.has("installing"), "fetch installed the bridge again");
    assert_eq!(
        server.run("ls -A ~/.local/share/corridor").await,
        format!("bridge-{VERSION}")
    );

    let mut second = server.chat("chat");
    second.wait_for(&server.connected()).await;
    assert_eq!(server.bridges().await, 2);
    for (client, tag) in [(&mut chat, "first"), (&mut second, "second")] {
        let from = client.len();
        client.say(&format!("from the {tag} client")).await;
        client.wait_from(from, "✓", LIMIT).await;
    }
    serve.wait_for("them: from the first client").await;
    serve.wait_for("them: from the second client").await;
}
