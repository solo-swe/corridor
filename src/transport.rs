//! The transport (the design's §4): one duplex byte stream to a command on the remote. The system's `ssh`
//! ([`ssh::SystemSsh`]) is one transport; [`local::Local`], with no SSH, is another; [`memory::InMemory`], with the
//! bridge in this process, a third, for the bridge program's tests.

#[cfg(feature = "direct-ssh")]
pub(crate) mod direct;
pub(crate) mod local;
pub(crate) mod memory;
pub(crate) mod ssh;

use std::future::Future;
use std::io;
use std::pin::Pin;

use tokio::io::{AsyncRead, AsyncWrite};

use crate::client::Error;

/// How a command on the remote exited: its code, or `None` when a signal ended it.
pub(crate) type Exit = Pin<Box<dyn Future<Output = io::Result<Option<i32>>> + Send>>;

/// A command running on the remote: its standard input, output and error, and its exit. Dropping it ends the
/// command.
pub(crate) struct Channel {
    pub(crate) input: Box<dyn AsyncWrite + Send + Unpin>,
    pub(crate) output: Box<dyn AsyncRead + Send + Unpin>,
    pub(crate) errors: Box<dyn AsyncRead + Send + Unpin>,
    pub(crate) exit: Exit,
}

/// Runs a command on the remote. The command is one of corridor's fixed command lines, which the remote's POSIX `sh`
/// runs, as `sshd` does.
pub(crate) trait Transport: Send + Sync {
    fn open(&self, command: &str) -> impl Future<Output = io::Result<Channel>> + Send;

    /// What a command that ended before the bridge's HELLO, with `code` and `stderr` (its last bytes), says about the
    /// connection: an error the user has to act on, or `None` for one to retry.
    fn explain(
        &self,
        code: Option<i32>,
        stderr: &[u8],
    ) -> impl Future<Output = Option<Error>> + Send {
        let _ = (code, stderr);
        std::future::ready(None)
    }

    /// Whether a command that exited with `code`, `stderr` its last bytes, was ended by the transport itself, not by
    /// the bridge: `ssh`'s own failure, which says what happened to the connection.
    fn failed_itself(&self, code: Option<i32>, stderr: &[u8]) -> bool {
        let _ = (code, stderr);
        false
    }

    /// Trusts the host key that [`Error::HostKeyUnknown`] gave with `fingerprint`, once the user confirmed it.
    fn trust(&self, fingerprint: &str) -> impl Future<Output = io::Result<()>> + Send {
        let _ = fingerprint;
        std::future::ready(Err(no_key_waiting()))
    }

    /// The URL that `line`, from the start command's stderr before the bridge's HELLO, asks the user to open to
    /// approve the login (Tailscale's check mode, the design's §4.4 and §4.5): an `https:` one only, or `None` for a
    /// line that is no such request. Only a transport whose logins can wait for one says so.
    fn approval_url(&self, line: &str) -> Option<String> {
        let _ = line;
        None
    }
}

/// The error for trusting a key when none waits for the user, or another one does.
pub(crate) fn no_key_waiting() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "no host key with that fingerprint waits for the user",
    )
}

/// The first `https:` URL in `line`, up to the next space, quote or angle bracket, with any trailing sentence
/// punctuation dropped: what an SSH transport's [`Transport::approval_url`] hands over. Any other scheme is no URL to
/// open.
pub(crate) fn https_url(line: &str) -> Option<String> {
    let start = line.find("https://")?;
    let url: String = line[start..]
        .chars()
        .take_while(|c| {
            !c.is_whitespace() && !c.is_control() && !matches!(c, '"' | '\'' | '<' | '>')
        })
        .collect();
    let url = url.trim_end_matches(['.', ',', ';', ':', ')', ']', '!', '?']);
    (url.len() > "https://".len()).then(|| url.to_owned())
}

#[cfg(test)]
mod tests;
