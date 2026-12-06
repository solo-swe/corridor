//! Fixtures: a remote with corridor's bridge and the suite's endpoint, reached by one transport, giving clients
//! connected to it. Both are this test binary: started as `<binary> corridor` it is the bridge, and as
//! `<binary> endpoint <socket>` the app's remote side serving the suite's protocol at the suite's `~/notes.sock`. The
//! endpoint runs in a process of its own, so what the benchmarks measure of this one is the client's alone.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitCode};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use corridor::{Client, Protocol, State, Target};
use tokio::time::timeout;

use crate::protocol::{Handler, Notes, NotesTcp, TCP_PORT};

#[cfg(feature = "direct-ssh")]
#[path = "direct_server.rs"]
#[allow(
    dead_code,
    reason = "the server's switches that the fixture doesn't turn"
)]
mod direct_server;

/// What this binary does when started as the bridge or the endpoint, if it was; `None` when it runs as itself.
pub fn as_remote() -> Option<ExitCode> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("corridor" | "--version") => Some(corridor::__private::bridge_main()),
        Some("endpoint") => Some(endpoint_main(&args.next().expect("the socket's path"))),
        Some("endpoint-tcp") => Some(endpoint_tcp_main()),
        Some("raw-source") => Some(raw_source_main(&args.next().expect("the socket's path"))),
        Some("raw-relay") => Some(raw_relay_main(&args.next().expect("the socket's path"))),
        _ => None,
    }
}

/// The size of the raw relay's reads and writes: the most corridor's own reader reads into at once, so the baseline
/// relay is as good as a plain relay gets.
const RAW_CHUNK: usize = 256 * 1024;

/// The baseline's endpoint (ADR 0001): listens at `socket`; on each connection, reads a byte count (8 bytes, little
/// endian) and writes that many bytes back, raw, in 128 KiB pieces as the suite's `Fill` does, until killed.
fn raw_source_main(socket: &str) -> ExitCode {
    use std::io::{Read, Write};

    let listener = std::os::unix::net::UnixListener::bind(socket).unwrap();
    for connection in listener.incoming() {
        let Ok(mut connection) = connection else {
            continue;
        };
        std::thread::spawn(move || {
            corridor::__private::widen_socket_buffers(&connection);
            let piece = vec![7_u8; 128 * 1024];
            let mut count = [0; 8];
            while connection.read_exact(&mut count).is_ok() {
                let mut left = usize::try_from(u64::from_le_bytes(count)).unwrap();
                while left > 0 {
                    let n = left.min(piece.len());
                    if connection.write_all(&piece[..n]).is_err() {
                        return;
                    }
                    left -= n;
                }
            }
        });
    }
    ExitCode::SUCCESS
}

/// The baseline's bridge (ADR 0001): connects to `socket` and copies its standard input there and the socket's bytes
/// to its standard output, as the bridge splices after the HELLOs, with no frame looked at, until the socket ends.
fn raw_relay_main(socket: &str) -> ExitCode {
    use std::io::{Read, Write};

    let socket = std::os::unix::net::UnixStream::connect(socket).unwrap();
    corridor::__private::widen_socket_buffers(&socket);
    let mut to_socket = socket.try_clone().unwrap();
    std::thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        let mut buffer = vec![0; RAW_CHUNK];
        while let Ok(n) = input.read(&mut buffer) {
            if n == 0 || to_socket.write_all(&buffer[..n]).is_err() {
                break;
            }
        }
        let _ = to_socket.shutdown(std::net::Shutdown::Write);
    });
    // Standard output's own file, written directly: Rust's `Stdout` is line-buffered, which would scan every byte.
    let mut output = std::fs::File::from(
        std::os::fd::AsFd::as_fd(&std::io::stdout())
            .try_clone_to_owned()
            .unwrap(),
    );
    let mut from_socket = socket;
    let mut buffer = vec![0; RAW_CHUNK];
    loop {
        match from_socket.read(&mut buffer) {
            Ok(0) | Err(_) => return ExitCode::SUCCESS,
            Ok(n) => {
                if output.write_all(&buffer[..n]).is_err() {
                    return ExitCode::SUCCESS;
                }
            }
        }
    }
}

/// Serves the suite's protocol at `socket` until killed.
fn endpoint_main(socket: &str) -> ExitCode {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let listener = tokio::net::UnixListener::bind(socket).unwrap();
        corridor::remote::serve::<Notes, _>(listener, Handler::default())
            .await
            .unwrap();
    });
    ExitCode::SUCCESS
}

/// Serves the suite's protocol on the loopback TCP port [`TCP_PORT`] until killed.
fn endpoint_tcp_main() -> ExitCode {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", TCP_PORT))
            .await
            .unwrap();
        corridor::remote::serve::<NotesTcp, _>(listener, Handler::default())
            .await
            .unwrap();
    });
    ExitCode::SUCCESS
}

/// The transports a scenario runs over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// This machine, with no SSH.
    Local,
    /// corridor's own SSH client (the design's §4.5), against the test server in this process on a loopback port,
    /// which runs commands in the remote's home as `Local` does.
    #[cfg(feature = "direct-ssh")]
    Direct,
    /// The system's `ssh`, against OpenSSH's `sshd` in the SSH test job's container (`tests/sshd/start.sh`), whose
    /// user's home is a folder this machine shares with it.
    Ssh,
    /// corridor's own SSH client against the same `sshd`: the two SSH implementations checked against each other.
    #[cfg(feature = "direct-ssh")]
    DirectSshd,
}

/// The test sshd's folder, when it runs: `CORRIDOR_TEST_SSH`, as `tests/sshd/start.sh` was given it.
fn sshd_folder() -> Option<PathBuf> {
    std::env::var_os("CORRIDOR_TEST_SSH").map(PathBuf::from)
}

impl Transport {
    /// Those this machine can run: those against the test sshd only where it runs.
    #[allow(
        dead_code,
        reason = "used by the scenarios, not the benchmarks, which share this fixture"
    )]
    pub fn available() -> Vec<Self> {
        let mut transports = vec![
            Self::Local,
            #[cfg(feature = "direct-ssh")]
            Self::Direct,
        ];
        if sshd_folder().is_some() {
            transports.push(Self::Ssh);
            #[cfg(feature = "direct-ssh")]
            transports.push(Self::DirectSshd);
        }
        transports
    }

    /// Whether it reaches the test sshd, whose user's home is one folder.
    fn reaches_sshd(self) -> bool {
        match self {
            Self::Ssh => true,
            #[cfg(feature = "direct-ssh")]
            Self::DirectSshd => true,
            #[cfg(feature = "direct-ssh")]
            Self::Direct => false,
            Self::Local => false,
        }
    }

    /// Those the benchmarks measure: the ones with a baseline ([`Fixture::cat`], [`Fixture::raw_route`]) over the same
    /// route.
    #[allow(dead_code, reason = "used by the benchmarks, which share this fixture")]
    pub fn benchmarked() -> Vec<Self> {
        vec![Self::Local]
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Local => "local",
            #[cfg(feature = "direct-ssh")]
            Self::Direct => "direct",
            Self::Ssh => "ssh",
            #[cfg(feature = "direct-ssh")]
            Self::DirectSshd => "direct-sshd",
        }
    }
}

/// How [`Transport::DirectSshd`] reaches the test sshd: as its user, with the key `tests/sshd/start.sh` made for it, the
/// server's key pinned.
#[cfg(feature = "direct-ssh")]
struct SshdLogin {
    /// The app's folder, where corridor keeps its known-hosts file.
    folder: TempDir,
    /// The key, in OpenSSH's format.
    key: String,
    fingerprint: String,
}

#[cfg(feature = "direct-ssh")]
impl SshdLogin {
    fn new(sshd: &Path) -> Self {
        let listed = std::process::Command::new("ssh-keygen")
            .arg("-lf")
            .arg(sshd.join("keys/host_ed25519.pub"))
            .output()
            .unwrap();
        Self {
            folder: TempDir::new(),
            key: fs::read_to_string(sshd.join("keys/client_ed25519")).unwrap(),
            fingerprint: String::from_utf8(listed.stdout)
                .unwrap()
                .split_whitespace()
                .nth(1)
                .unwrap()
                .to_owned(),
        }
    }

    fn target(&self) -> Target {
        let user = std::env::var("USER").expect("the sshd's user is this one, named in USER");
        Target::direct("127.0.0.1", user, self.folder.path())
            .port(2222)
            .key(corridor::SshKey::from_openssh(&self.key, None).unwrap())
            .host_key(&self.fingerprint)
            .into()
    }
}

/// The test server for [`Transport::Direct`], on a runtime of its own: a scenario's runtime is its client's, and the
/// server outlives none of it.
#[cfg(feature = "direct-ssh")]
struct DirectRemote {
    server: direct_server::DirectServer,
    runtime: Option<tokio::runtime::Runtime>,
    /// The app's folder, where corridor keeps its known-hosts file.
    folder: TempDir,
    /// The server's host key's fingerprint, pinned in the target, as an app that was given it would.
    fingerprint: String,
}

#[cfg(feature = "direct-ssh")]
impl DirectRemote {
    /// A server that takes `none`, as a Tailscale SSH server does, running commands in `home`.
    fn start(home: &Path) -> Self {
        use direct_server::{DirectServer, Method, Settings};

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let settings = Settings {
            offers: vec![Method::None],
            ..Settings::new()
        };
        let fingerprint = settings
            .host_key
            .public_key()
            .fingerprint(russh::keys::HashAlg::Sha256)
            .to_string();
        // From a thread of its own: the fixture is made on the scenario's runtime, which mustn't block on another.
        let server = std::thread::scope(|scope| {
            scope
                .spawn(|| runtime.block_on(DirectServer::start(home, settings)))
                .join()
                .unwrap()
        });
        Self {
            server,
            runtime: Some(runtime),
            folder: TempDir::new(),
            fingerprint,
        }
    }

    fn target(&self) -> Target {
        Target::direct("127.0.0.1", "ana", self.folder.path())
            .port(self.server.port())
            .host_key(&self.fingerprint)
            .into()
    }
}

#[cfg(feature = "direct-ssh")]
impl Drop for DirectRemote {
    /// Ends the server's connections and their commands without waiting, since a scenario drops its fixture on its own
    /// runtime, where blocking isn't allowed.
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// What the remote has when the scenario starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Remote {
    /// The bridge, and the endpoint listening.
    Installed,
    /// No bridge; the endpoint listening.
    Missing,
    /// The bridge, printing this many bytes before it starts, as a login banner would; the endpoint listening.
    Noisy(usize),
    /// The bridge, and nothing listening at the endpoint.
    NoEndpoint,
}

/// A remote reached over one transport.
pub struct Fixture {
    transport: Transport,
    /// The test server, for [`Transport::Direct`]; ended before the home it runs commands in is deleted.
    #[cfg(feature = "direct-ssh")]
    direct: Option<DirectRemote>,
    /// The login to the test sshd, for [`Transport::DirectSshd`].
    #[cfg(feature = "direct-ssh")]
    sshd_login: Option<SshdLogin>,
    home: TempDir,
    endpoints: Mutex<Vec<Child>>,
}

impl Fixture {
    /// Sets the remote up.
    pub fn new(transport: Transport, remote: Remote) -> Self {
        // The test sshd's user has one home, made afresh for each scenario: the scenarios run one at a time.
        let sshd = transport
            .reaches_sshd()
            .then(|| sshd_folder().expect("this transport runs with the test sshd"));
        let home = sshd
            .as_ref()
            .map_or_else(TempDir::new, |sshd| TempDir::fresh(sshd.join("home")));
        let fixture = Self {
            transport,
            #[cfg(feature = "direct-ssh")]
            direct: (transport == Transport::Direct).then(|| DirectRemote::start(home.path())),
            #[cfg(feature = "direct-ssh")]
            sshd_login: (transport == Transport::DirectSshd)
                .then(|| SshdLogin::new(sshd.as_deref().expect("it reaches the sshd"))),
            home,
            endpoints: Mutex::new(Vec::new()),
        };
        match remote {
            Remote::Installed => {
                fixture.install("");
                fixture.serve();
            }
            Remote::Missing => fixture.serve(),
            Remote::Noisy(bytes) => {
                fixture.install(&format!("head -c {bytes} /dev/zero | tr '\\0' x\n"));
                fixture.serve();
            }
            Remote::NoEndpoint => fixture.install(""),
        }
        fixture
    }

    /// Installs the bridge where a client of this corridor version starts it, running `prelude` first. It notes its
    /// process ID in `bridge.pid`.
    pub fn install(&self, prelude: &str) {
        let folder = self.home.path().join(".local/share/corridor");
        fs::create_dir_all(&folder).unwrap();
        let exe = std::env::current_exe().unwrap();
        let exe = exe.to_str().unwrap();
        assert!(!exe.contains('\''), "the test binary's path has a quote");
        let program = folder.join(format!("bridge-{}", corridor::__private::BRIDGE_VERSION));
        fs::write(
            &program,
            format!("#!/bin/sh\necho $$ > \"$HOME/bridge.pid\"\n{prelude}exec '{exe}' \"$@\"\n"),
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    }

    /// The install folder, shared by every app on the remote.
    #[allow(
        dead_code,
        reason = "used by the scenarios, not the benchmarks, which share this fixture"
    )]
    pub fn install_folder(&self) -> PathBuf {
        self.home.path().join(".local/share/corridor")
    }

    /// Puts a file where the install folder goes, so an install can't make it.
    #[allow(
        dead_code,
        reason = "used by the scenarios, not the benchmarks, which share this fixture"
    )]
    pub fn block_install_folder(&self) {
        let folder = self.install_folder();
        fs::create_dir_all(folder.parent().unwrap()).unwrap();
        fs::write(folder, "in the way").unwrap();
    }

    /// Removes the file [`block_install_folder`](Self::block_install_folder) put there, as the user would.
    #[allow(
        dead_code,
        reason = "used by the scenarios, not the benchmarks, which share this fixture"
    )]
    pub fn unblock_install_folder(&self) {
        fs::remove_file(self.install_folder()).unwrap();
    }

    /// Installs the bridge as corridor does, a program in the install folder, so it runs from there as an installed
    /// bridge does and prunes the folder: a copy of this binary.
    #[allow(
        dead_code,
        reason = "used by the scenarios, not the benchmarks, which share this fixture"
    )]
    pub fn install_copy(&self) {
        let folder = self.install_folder();
        fs::create_dir_all(&folder).unwrap();
        let program = folder.join(format!("bridge-{}", corridor::__private::BRIDGE_VERSION));
        fs::copy(std::env::current_exe().unwrap(), program).unwrap();
    }

    /// Starts the endpoint, serving the suite's protocol, and returns once it listens. It runs until the fixture is
    /// dropped.
    pub fn serve(&self) {
        let socket = self.home.path().join("notes.sock");
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("endpoint")
            .arg(&socket)
            .spawn()
            .unwrap();
        self.endpoints.lock().unwrap().push(child);
        for _ in 0..500 {
            if socket.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the endpoint didn't start listening");
    }

    /// Starts an endpoint serving the suite's protocol on the loopback TCP port [`TCP_PORT`], and returns once it
    /// listens. It runs until the fixture is dropped.
    #[allow(
        dead_code,
        reason = "used by the scenarios, not the benchmarks, which share this fixture"
    )]
    pub fn serve_tcp(&self) {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("endpoint-tcp")
            .spawn()
            .unwrap();
        self.endpoints.lock().unwrap().push(child);
        for _ in 0..500 {
            // A connection that closes at once, which the endpoint serves as a client that went away.
            if std::net::TcpStream::connect(("127.0.0.1", TCP_PORT)).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the TCP endpoint didn't start listening");
    }

    /// Writes an executable `script` at `name` in the remote's home.
    #[allow(
        dead_code,
        reason = "used by the scenarios, not the benchmarks, which share this fixture"
    )]
    pub fn write_program(&self, name: &str, script: &str) {
        let program = self.home.path().join(name);
        fs::write(&program, script).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    }

    /// The remote's home.
    #[allow(
        dead_code,
        reason = "used by the scenarios, not the benchmarks, which share this fixture"
    )]
    pub fn home(&self) -> &Path {
        self.home.path()
    }

    /// The process IDs of the endpoints and sources this fixture started, oldest first.
    #[allow(dead_code, reason = "used by the benchmarks, which share this fixture")]
    pub fn endpoint_pids(&self) -> Vec<u32> {
        self.endpoints
            .lock()
            .unwrap()
            .iter()
            .map(Child::id)
            .collect()
    }

    /// The process ID of the bridge started last.
    pub fn bridge_pid(&self) -> String {
        fs::read_to_string(self.home.path().join("bridge.pid"))
            .unwrap()
            .trim()
            .to_owned()
    }

    /// Ends the bridge started last, as a crash would.
    pub fn kill_bridge(&self) {
        let killed = std::process::Command::new("kill")
            .args(["-9", &self.bridge_pid()])
            .status()
            .unwrap();
        assert!(killed.success());
    }

    fn target(&self) -> Target {
        match self.transport {
            Transport::Local => Target::local(self.home.path()),
            #[cfg(feature = "direct-ssh")]
            Transport::Direct => self
                .direct
                .as_ref()
                .expect("a direct fixture has its server")
                .target(),
            // A host in ~/.ssh/config, its key in ~/.ssh/known_hosts (`tests/sshd/start.sh`).
            Transport::Ssh => Target::ssh("corridor-test"),
            #[cfg(feature = "direct-ssh")]
            Transport::DirectSshd => self
                .sshd_login
                .as_ref()
                .expect("a direct-sshd fixture has its login")
                .target(),
        }
    }

    /// A client of protocol `P`, connecting.
    pub fn client<P: Protocol>(&self) -> Client<P> {
        Client::<P>::connect(self.target()).unwrap()
    }

    /// The bulk baseline's route (ADR 0001): a raw source listening at `~/raw.sock`, and a command that starts a raw
    /// relay to it as the transport starts the bridge. The relay copies bytes as the bridge does after its HELLOs;
    /// the source writes raw bytes as the endpoint writes a bytes stream, without frames.
    #[allow(dead_code, reason = "used by the benchmarks, which share this fixture")]
    pub fn raw_route(&self) -> tokio::process::Command {
        let socket = self.home.path().join("raw.sock");
        if !socket.exists() {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("raw-source")
                .arg(&socket)
                .spawn()
                .unwrap();
            self.endpoints.lock().unwrap().push(child);
            for _ in 0..500 {
                if socket.exists() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let exe = std::env::current_exe().unwrap();
        let exe = exe.to_str().unwrap();
        assert!(!exe.contains('\''), "the test binary's path has a quote");
        match self.transport {
            Transport::Local => {
                let mut command = tokio::process::Command::new("sh");
                command
                    .args(["-c", &format!("exec '{exe}' raw-relay \"$HOME/raw.sock\"")])
                    .current_dir(self.home.path())
                    .env_clear()
                    .env("HOME", self.home.path())
                    .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                    .kill_on_drop(true);
                command
            }
            #[cfg(feature = "direct-ssh")]
            Transport::Direct => {
                unreachable!("the benchmarks measure only Transport::benchmarked()")
            }
            Transport::Ssh => unreachable!("the benchmarks measure only Transport::benchmarked()"),
            #[cfg(feature = "direct-ssh")]
            Transport::DirectSshd => {
                unreachable!("the benchmarks measure only Transport::benchmarked()")
            }
        }
    }

    /// `cat` on the remote, started as the transport starts the bridge: the benchmarks' baseline (ADR 0001).
    #[allow(dead_code, reason = "used by the benchmarks, which share this fixture")]
    pub fn cat(&self) -> tokio::process::Command {
        match self.transport {
            Transport::Local => {
                let mut command = tokio::process::Command::new("sh");
                command
                    .args(["-c", "cat"])
                    .current_dir(self.home.path())
                    .env_clear()
                    .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                    .kill_on_drop(true);
                command
            }
            #[cfg(feature = "direct-ssh")]
            Transport::Direct => {
                unreachable!("the benchmarks measure only Transport::benchmarked()")
            }
            Transport::Ssh => unreachable!("the benchmarks measure only Transport::benchmarked()"),
            #[cfg(feature = "direct-ssh")]
            Transport::DirectSshd => {
                unreachable!("the benchmarks measure only Transport::benchmarked()")
            }
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for mut endpoint in self.endpoints.lock().unwrap().drain(..) {
            let _ = endpoint.kill();
            let _ = endpoint.wait();
        }
    }
}

/// Waits up to 20 s for the client's state to satisfy `wanted`, and gives it.
pub async fn wait_for<P: Protocol>(client: &Client<P>, wanted: impl Fn(&State) -> bool) -> State {
    let mut state = client.state();
    let waiting = async { state.wait_for(wanted).await.unwrap().clone() };
    timeout(Duration::from_secs(20), waiting)
        .await
        .expect("the state didn't come")
}

/// Whether the process `pid` is still running.
pub fn running(pid: &str) -> bool {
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
            "corridor-scenario-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    /// The folder at `path`, emptied: what an earlier one left there is removed first.
    fn fresh(path: PathBuf) -> Self {
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
