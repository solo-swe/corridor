//! `SystemSsh`: the system's `ssh` as a child process (the design's §4). A [`Route`] says how the machine is reached:
//! the destination, the host keys it trusts, how it logs in, and what `ssh`'s errors mean.

pub(crate) mod open_ssh;

use std::ffi::OsString;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::process::Command;

use super::{Channel, Transport};
use crate::client::Error;

/// How a machine is reached over `ssh`: plain SSH ([`open_ssh::OpenSsh`]), or a network that vouches for its machines.
pub(crate) trait Route: Send + Sync {
    /// The arguments that find the machine, trust its host key and log in: `-o` options, then `--` and the
    /// destination. `ssh` is the program to ask about the user's configuration.
    fn dial(&self, ssh: &Path) -> impl Future<Output = io::Result<Vec<OsString>>> + Send;

    /// What an `ssh` that failed (exit 255) before the HELLO means, from the end of its `stderr`: an error the user
    /// has to act on, or `None` for a network error, to retry.
    fn explain(&self, ssh: &Path, stderr: &str) -> impl Future<Output = Option<Error>> + Send;

    /// Trusts the host key that [`Error::HostKeyUnknown`] gave with `fingerprint`, once the user confirmed it.
    fn trust(&self, fingerprint: &str) -> impl Future<Output = io::Result<()>> + Send;
}

/// The exit code of `ssh` itself failing, rather than the remote command's.
const SSH_FAILED: i32 = 255;

/// The options every connection runs with, before the route's: no terminal, never a prompt, keep-alives, a host
/// key checked and never added by `ssh` itself, and no forwarding of ports, the agent or X11.
const OPTIONS: [&str; 15] = [
    "-T",
    "-o",
    "BatchMode=yes",
    "-o",
    "ServerAliveInterval=15",
    "-o",
    "ServerAliveCountMax=3",
    "-o",
    "StrictHostKeyChecking=yes",
    "-o",
    "UpdateHostKeys=no",
    "-o",
    "ClearAllForwardings=yes",
    "-o",
    "ForwardAgent=no",
];

/// Runs commands on a machine through the system's `ssh`, reached by `route`.
#[derive(Debug)]
pub(crate) struct SystemSsh<R> {
    ssh: PathBuf,
    route: R,
}

impl<R: Route> SystemSsh<R> {
    /// The `ssh` on `PATH`.
    pub(crate) fn new(route: R) -> Self {
        Self::with_program("ssh", route)
    }

    pub(crate) fn with_program(ssh: impl Into<PathBuf>, route: R) -> Self {
        Self {
            ssh: ssh.into(),
            route,
        }
    }

    async fn spawn(&self, command: &str) -> io::Result<Channel> {
        let dial = self.route.dial(&self.ssh).await?;
        let mut child = Command::new(&self.ssh)
            .args(arguments(dial, command))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let piped = |what| io::Error::other(format!("ssh's {what} wasn't piped"));
        let input = child.stdin.take().ok_or_else(|| piped("stdin"))?;
        let output = child.stdout.take().ok_or_else(|| piped("stdout"))?;
        let errors = child.stderr.take().ok_or_else(|| piped("stderr"))?;
        tracing::debug!(pid = child.id(), "ssh started");
        Ok(Channel {
            input: Box::new(input),
            output: Box::new(output),
            errors: Box::new(errors),
            exit: Box::pin(async move { Ok(child.wait().await?.code()) }),
        })
    }
}

impl<R: Route> Transport for SystemSsh<R> {
    fn open(&self, command: &str) -> impl Future<Output = io::Result<Channel>> + Send {
        self.spawn(command)
    }

    async fn explain(&self, code: Option<i32>, stderr: &[u8]) -> Option<Error> {
        if code != Some(SSH_FAILED) {
            return None;
        }
        self.route
            .explain(&self.ssh, &String::from_utf8_lossy(stderr))
            .await
    }

    /// `ssh` exits 255 for its own failures, saying why on stderr, and also, saying nothing, when the remote command
    /// was killed by a signal: only the first is the connection's.
    fn failed_itself(&self, code: Option<i32>, stderr: &[u8]) -> bool {
        code == Some(SSH_FAILED)
            && String::from_utf8_lossy(stderr)
                .lines()
                .any(|line| !line.trim().is_empty())
    }

    fn trust(&self, fingerprint: &str) -> impl Future<Output = io::Result<()>> + Send {
        self.route.trust(fingerprint)
    }

    /// A login can wait for the user: `ssh` prints a server's auth banner to stderr, and a Tailscale SSH server's
    /// check mode sends its URL there while it holds the login (the design's §4.4).
    fn approval_url(&self, line: &str) -> Option<String> {
        super::https_url(line)
    }
}

/// The whole argument list: corridor's options, the route's, and `command` run by the remote's `sh`, whatever the
/// user's login shell is.
fn arguments(dial: Vec<OsString>, command: &str) -> Vec<OsString> {
    debug_assert!(!command.contains('\''), "a fixed command has no quote");
    OPTIONS
        .iter()
        .map(OsString::from)
        .chain(dial)
        .chain([OsString::from(format!("exec sh -c '{command}'"))])
        .collect()
}

#[cfg(test)]
mod tests;
