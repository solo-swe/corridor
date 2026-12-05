//! `OpenSsh`: the plain SSH route (the design's §4.1 and §4.2). The machine is the user's own destination or
//! `~/.ssh/config` alias; logging in is the user's keys and agent; a host key is pinned on first use, once the user
//! confirms its fingerprint, in corridor's own known-hosts file, and a changed one is a hard stop.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::time::timeout;

use super::Route;
use crate::client::Error;
use crate::transport::no_key_waiting;

/// The user's own known-hosts files when `ssh -G` can't say: OpenSSH's default.
const DEFAULT_USER_FILES: [&str; 2] = ["~/.ssh/known_hosts", "~/.ssh/known_hosts2"];

/// How long reading an unknown host's key may take.
const SCAN_TIME: Duration = Duration::from_secs(30);

/// The plain SSH route to `destination`, pinning host keys in `known_hosts`.
#[derive(Debug)]
pub(crate) struct OpenSsh {
    destination: String,
    known_hosts: PathBuf,
    keygen: PathBuf,
    /// The key of an unknown host, read when `ssh` refused it, waiting for the user to confirm its fingerprint.
    waiting: Mutex<Option<UnconfirmedKey>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct UnconfirmedKey {
    fingerprint: String,
    /// The known-hosts lines `ssh` wrote for it.
    lines: String,
}

/// What an `ssh` that failed says.
#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    HostKeyUnknown,
    HostKeyChanged,
    AuthFailed(String),
    /// Anything else: the network, the name not resolving, the server down.
    Other,
}

impl OpenSsh {
    /// The route to `destination` (checked with [`check_destination`]), with corridor's known-hosts file at
    /// `known_hosts`.
    pub(crate) fn new(destination: String, known_hosts: PathBuf) -> Self {
        Self::with_keygen(destination, known_hosts, "ssh-keygen")
    }

    pub(crate) fn with_keygen(
        destination: String,
        known_hosts: PathBuf,
        keygen: impl Into<PathBuf>,
    ) -> Self {
        Self {
            destination,
            known_hosts,
            keygen: keygen.into(),
            waiting: Mutex::new(None),
        }
    }

    fn waiting(&self) -> std::sync::MutexGuard<'_, Option<UnconfirmedKey>> {
        self.waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Reads the host's key as `ssh` sees it, through the user's configuration (aliases, ports, jump hosts, a
    /// `HostKeyAlias`): `ssh` accepts it into a scratch file of corridor's, then fails to log in, since it offers no
    /// credential, so nothing runs on the host. The fingerprint is `ssh-keygen`'s.
    async fn scan(&self, ssh: &Path) -> io::Result<UnconfirmedKey> {
        let folder = self.known_hosts.parent().unwrap_or(Path::new("."));
        tokio::fs::create_dir_all(folder).await?;
        let scratch = folder.join(format!(".scan-{:016x}", crate::client::random()));
        let scanned = timeout(SCAN_TIME, self.scan_into(ssh, &scratch)).await;
        let _ = tokio::fs::remove_file(&scratch).await;
        scanned.map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "reading the host key took too long",
            )
        })?
    }

    async fn scan_into(&self, ssh: &Path, scratch: &Path) -> io::Result<UnconfirmedKey> {
        let quoted = quote(scratch)?;
        let status = Command::new(ssh)
            .args(scan_arguments(&quoted, &self.destination))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .status()
            .await?;
        tracing::debug!(?status, "ssh read the host key");
        let lines = tokio::fs::read_to_string(scratch).await.unwrap_or_default();
        if lines.trim().is_empty() {
            return Err(io::Error::other("ssh wrote no host key"));
        }
        let listed = Command::new(&self.keygen)
            .arg("-l")
            .arg("-f")
            .arg(scratch)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await?;
        let fingerprint = fingerprint(&String::from_utf8_lossy(&listed.stdout))
            .ok_or_else(|| io::Error::other("ssh-keygen gave no fingerprint"))?;
        Ok(UnconfirmedKey { fingerprint, lines })
    }

    async fn append(&self, lines: &str) -> io::Result<()> {
        append_known_hosts(&self.known_hosts, lines).await
    }
}

/// Adds `lines` to corridor's known-hosts file at `path`, made with mode 0600 (and its folder) if it isn't there: the
/// file is only ever added to.
pub(crate) async fn append_known_hosts(path: &Path, lines: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        tokio::fs::create_dir_all(folder).await?;
    }
    let mut options = tokio::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path).await?;
    let mut lines = lines.to_owned();
    if !lines.ends_with('\n') {
        lines.push('\n');
    }
    file.write_all(lines.as_bytes()).await?;
    file.sync_all().await
}

impl Route for OpenSsh {
    async fn dial(&self, ssh: &Path) -> io::Result<Vec<OsString>> {
        let config = Command::new(ssh)
            .arg("-G")
            .arg("--")
            .arg(&self.destination)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await;
        let user_files = match &config {
            Ok(output) if output.status.success() => {
                user_known_hosts(&String::from_utf8_lossy(&output.stdout))
            }
            _ => None,
        };
        let user_files = user_files.unwrap_or_else(|| {
            DEFAULT_USER_FILES
                .iter()
                .map(|&file| file.to_owned())
                .collect()
        });
        Ok(dial_arguments(
            &user_files,
            &quote(&self.known_hosts)?,
            &self.destination,
        ))
    }

    async fn explain(&self, ssh: &Path, stderr: &str) -> Option<Error> {
        match refusal(stderr) {
            Refusal::HostKeyChanged => Some(Error::HostKeyChanged),
            Refusal::AuthFailed(reason) => Some(Error::AuthFailed { reason }),
            Refusal::Other => None,
            Refusal::HostKeyUnknown => match self.scan(ssh).await {
                Ok(waiting) => {
                    let fingerprint = waiting.fingerprint.clone();
                    *self.waiting() = Some(waiting);
                    Some(Error::HostKeyUnknown { fingerprint })
                }
                Err(error) => {
                    tracing::warn!(%error, "the unknown host's key couldn't be read");
                    None
                }
            },
        }
    }

    async fn trust(&self, fingerprint: &str) -> io::Result<()> {
        let waiting = {
            let mut waiting = self.waiting();
            match waiting.take() {
                Some(key) if key.fingerprint == fingerprint => key,
                other => {
                    *waiting = other;
                    return Err(no_key_waiting());
                }
            }
        };
        if let Err(error) = self.append(&waiting.lines).await {
            *self.waiting() = Some(waiting);
            return Err(error);
        }
        tracing::info!(fingerprint, "host key trusted");
        Ok(())
    }
}

/// Whether `destination` can go to `ssh` as its destination argument: not empty, not an option, and no spaces or
/// control characters.
pub(crate) fn check_destination(destination: &str) -> Result<(), String> {
    if destination.is_empty()
        || destination.starts_with('-')
        || destination
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!("{destination:?} isn't an ssh destination"));
    }
    Ok(())
}

/// Where corridor keeps the app's pinned host keys by default: the app's configuration folder, in a `corridor`
/// folder of its own (`~/.config/<app>/corridor/known_hosts` on Linux, `~/Library/Application Support/...` on
/// macOS, `%APPDATA%\...` on Windows).
pub(crate) fn default_known_hosts(app: &str) -> Option<PathBuf> {
    let env = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let base = if cfg!(windows) {
        env("APPDATA")?
    } else if cfg!(target_os = "macos") {
        env("HOME")?.join("Library/Application Support")
    } else {
        env("XDG_CONFIG_HOME").or_else(|| Some(env("HOME")?.join(".config")))?
    };
    Some(base.join(app).join("corridor").join("known_hosts"))
}

/// The route's arguments: the user's known-hosts files and corridor's, then the destination.
fn dial_arguments(user_files: &[String], ours: &str, destination: &str) -> Vec<OsString> {
    let files: Vec<String> = user_files
        .iter()
        .map(|file| format!("\"{file}\""))
        .chain([ours.to_owned()])
        .collect();
    vec![
        "-o".into(),
        format!("UserKnownHostsFile={}", files.join(" ")).into(),
        "--".into(),
        destination.into(),
    ]
}

/// The arguments that read a host's key into `scratch` (quoted): accepted into that file alone, and logging in
/// with no credential at all, so the login fails.
fn scan_arguments(scratch: &str, destination: &str) -> Vec<OsString> {
    [
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "StrictHostKeyChecking=accept-new",
        "-o",
        &format!("UserKnownHostsFile={scratch}"),
        "-o",
        &format!("GlobalKnownHostsFile={scratch}"),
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
        destination,
        "exit 0",
    ]
    .into_iter()
    .map(OsString::from)
    .collect()
}

/// A path for an `ssh` option, in double quotes, which `ssh` takes for paths with spaces.
fn quote(path: &Path) -> io::Result<String> {
    match path.to_str() {
        Some(path) if !path.contains('"') => Ok(format!("\"{path}\"")),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} can't go in an ssh option", path.display()),
        )),
    }
}

/// The user's known-hosts files from `ssh -G`'s output: `userknownhostsfile <file> <file>...`.
fn user_known_hosts(config: &str) -> Option<Vec<String>> {
    let line = config
        .lines()
        .find_map(|line| line.strip_prefix("userknownhostsfile "))?;
    let files: Vec<String> = line
        .split_whitespace()
        .filter(|file| !file.contains('"'))
        .map(str::to_owned)
        .collect();
    (!files.is_empty()).then_some(files)
}

/// The first fingerprint in `ssh-keygen -l`'s output: `256 SHA256:<base64> <host> (ED25519)`.
fn fingerprint(listed: &str) -> Option<String> {
    listed
        .lines()
        .find_map(|line| line.split_whitespace().nth(1))
        .filter(|fingerprint| fingerprint.starts_with("SHA256:"))
        .map(str::to_owned)
}

/// What OpenSSH's messages on `stderr` say about a failed connection.
fn refusal(stderr: &str) -> Refusal {
    if stderr.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
        || stderr.contains("POSSIBLE DNS SPOOFING DETECTED")
        || (stderr.contains("Host key for") && stderr.contains("has changed"))
    {
        Refusal::HostKeyChanged
    } else if stderr.contains("host key is known for") {
        Refusal::HostKeyUnknown
    } else if let Some(line) = stderr.lines().find(|line| {
        line.contains("Permission denied") || line.contains("Too many authentication failures")
    }) {
        Refusal::AuthFailed(line.trim().to_owned())
    } else {
        Refusal::Other
    }
}

#[cfg(test)]
mod tests;
