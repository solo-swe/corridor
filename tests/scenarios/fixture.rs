//! Fixtures: a remote with the suite's bridge, reached by one transport, giving clients connected to it. The
//! bridge is this test binary, which serves when started as `<binary> corridor`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use corridor::{Client, Protocol, State, Target};
use tokio::time::timeout;

/// The transports a scenario runs over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// This machine, with no SSH.
    Local,
}

impl Transport {
    /// Those this machine can run.
    pub fn available() -> Vec<Self> {
        vec![Self::Local]
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Local => "local",
        }
    }
}

/// What the remote has when the scenario starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Remote {
    /// The bridge, installed for `notes`.
    Installed,
    /// No bridge.
    Missing,
    /// The bridge, printing this many bytes before it starts, as a login banner would.
    Noisy(usize),
    /// The bridge installed under another app's name.
    InstalledAs(&'static str),
}

/// A remote reached over one transport.
pub struct Fixture {
    transport: Transport,
    home: TempDir,
}

impl Fixture {
    pub fn new(transport: Transport, remote: Remote) -> Self {
        let fixture = Self {
            transport,
            home: TempDir::new(),
        };
        match remote {
            Remote::Installed => fixture.install("notes", ""),
            Remote::Missing => {}
            Remote::Noisy(bytes) => {
                fixture.install(
                    "notes",
                    &format!("head -c {bytes} /dev/zero | tr '\\0' x\n"),
                );
            }
            Remote::InstalledAs(name) => fixture.install(name, ""),
        }
        fixture
    }

    /// Installs the bridge for the app `name` at release 1.4.0, running `prelude` first.
    pub fn install(&self, name: &str, prelude: &str) {
        let folder = self
            .home
            .path()
            .join(format!(".local/share/{name}/corridor"));
        fs::create_dir_all(&folder).unwrap();
        let exe = std::env::current_exe().unwrap();
        let exe = exe.to_str().unwrap();
        assert!(!exe.contains('\''), "the test binary's path has a quote");
        let program = folder.join(format!("{name}-1.4.0"));
        fs::write(
            &program,
            format!("#!/bin/sh\n{prelude}exec '{exe}' \"$@\"\n"),
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn target(&self) -> Target {
        match self.transport {
            Transport::Local => Target::local(self.home.path()),
        }
    }

    /// A client of protocol `P`, connecting.
    pub fn client<P: Protocol>(&self) -> Client<P> {
        Client::<P>::builder(self.target()).connect().unwrap()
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

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
