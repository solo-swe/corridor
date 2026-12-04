//! `Local`: the remote is this machine, with no SSH. It runs the command with `sh -c` in a home of its own, which
//! tests point at a temporary folder.

use std::ffi::OsString;
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;

use tokio::process::Command;

use super::{Channel, Transport};

/// Runs commands on this machine, as `sshd` would on a remote: `sh -c <command>`, with `HOME` set and no other
/// environment than `PATH`.
#[derive(Debug, Clone)]
pub(crate) struct Local {
    home: PathBuf,
    shell: PathBuf,
    /// The commands' `PATH`, if not this process's.
    path: Option<OsString>,
}

impl Local {
    /// A remote whose home is `home`, with the `sh` on `PATH`.
    pub(crate) fn new(home: impl Into<PathBuf>) -> Self {
        Self {
            home: home.into(),
            shell: PathBuf::from("sh"),
            path: None,
        }
    }

    /// The same remote, whose commands find their programs on `path` instead.
    #[cfg(all(test, unix))]
    pub(crate) fn with_path(self, path: impl Into<OsString>) -> Self {
        Self {
            path: Some(path.into()),
            ..self
        }
    }

    fn spawn(&self, command: &str) -> io::Result<Channel> {
        let path = self
            .path
            .clone()
            .or_else(|| std::env::var_os("PATH"))
            .unwrap_or_default();
        let mut child = Command::new(&self.shell)
            .arg("-c")
            .arg(command)
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let piped = |what| io::Error::other(format!("the child's {what} wasn't piped"));
        let input = child.stdin.take().ok_or_else(|| piped("stdin"))?;
        let output = child.stdout.take().ok_or_else(|| piped("stdout"))?;
        let errors = child.stderr.take().ok_or_else(|| piped("stderr"))?;
        tracing::debug!(pid = child.id(), "local command started");
        Ok(Channel {
            input: Box::new(input),
            output: Box::new(output),
            errors: Box::new(errors),
            exit: Box::pin(async move { Ok(child.wait().await?.code()) }),
        })
    }
}

impl Transport for Local {
    fn open(&self, command: &str) -> impl Future<Output = io::Result<Channel>> + Send {
        std::future::ready(self.spawn(command))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use tokio::io::AsyncReadExt;

    use super::*;
    use crate::wire::frame::{Frame, Kind};
    use crate::wire::io::{FrameReader, FrameWriter};
    use crate::wire::streams::StreamId;

    async fn run(command: &str) -> (Vec<u8>, Vec<u8>, Option<i32>) {
        let mut channel = Local::new("/nonexistent/home").open(command).await.unwrap();
        drop(channel.input);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        channel.output.read_to_end(&mut out).await.unwrap();
        channel.errors.read_to_end(&mut err).await.unwrap();
        (out, err, channel.exit.await.unwrap())
    }

    #[tokio::test]
    async fn a_command_gives_its_output_errors_and_exit_code() {
        assert_eq!(
            run("echo out; echo err >&2; exit 3").await,
            (b"out\n".to_vec(), b"err\n".to_vec(), Some(3))
        );
    }

    #[tokio::test]
    async fn the_command_runs_in_its_own_home_without_the_callers_environment() {
        let (out, _, code) = run("printf '%s|%s' \"$HOME\" \"${CARGO_PKG_NAME:-unset}\"").await;
        assert_eq!(
            (String::from_utf8(out).unwrap(), code),
            ("/nonexistent/home|unset".to_owned(), Some(0))
        );
    }

    #[tokio::test]
    async fn a_missing_program_exits_127_as_sh_says() {
        let (_, err, code) = run("exec corridor-test-no-such-program").await;
        assert_eq!(code, Some(127));
        assert_ne!(err, [0_u8; 0]);
    }

    #[tokio::test]
    async fn a_shell_that_isnt_there_fails_to_open() {
        let local = Local {
            home: PathBuf::from("/"),
            shell: PathBuf::from("/nonexistent/sh"),
            path: None,
        };
        assert_eq!(
            local.open("true").await.err().map(|e| e.kind()),
            Some(io::ErrorKind::NotFound)
        );
    }

    #[tokio::test]
    async fn frames_go_through_a_local_command_and_back() {
        let channel = Local::new("/")
            .open("echo 'a motd'; exec cat")
            .await
            .unwrap();
        let mut writer = FrameWriter::new(channel.input);
        let mut reader = FrameReader::new(channel.output);
        let frame = Frame::new(Kind::Msg, StreamId::from_wire(1), b"\"ping\"".to_vec()).unwrap();
        writer.queue_preamble();
        writer.queue(&frame);
        writer.close().await.unwrap();
        reader.read_preamble().await.unwrap();
        assert_eq!(reader.read().await.unwrap(), Some(frame));
        assert_eq!(reader.read().await.unwrap(), None);
        assert_eq!(channel.exit.await.unwrap(), Some(0));
    }
}
