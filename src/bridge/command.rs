//! A command endpoint (ADR 0002): there is no socket to splice, so the bridge serves the client's streams itself, with
//! corridor's remote side, and runs the app's command once per stream. The command is run as an argument list, never
//! through a shell, with the stream's kind as its last argument and the request as JSON on its standard input.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdout};
use tokio::task::JoinHandle;

use crate::endpoint::{CommandLine, Endpoint};
use crate::remote::{ByteSink, Ctx, EventSink, Handle};
use crate::wire::frame::{MAX_DATA, MAX_MSG};
use crate::wire::messages::EndError;
use crate::{Protocol, RemoteError};

/// The last part of a command's standard error kept, for its error.
const STDERR_TAIL: usize = 4 * 1024;

/// A command endpoint's protocol: the bridge knows no app's types, so every message is JSON as it came.
pub(crate) struct Commands;

impl Protocol for Commands {
    // Never checked: the bridge answers the client's HELLO with the client's own app.
    const NAME: &'static str = "command";
    const VERSION: u32 = 0;
    const ENDPOINT: Endpoint = Endpoint::command(&["command"]);
    type Call = Value;
    type Reply = Value;
    type Subscribe = Value;
    type Event = Value;
}

/// The command, found: the program to run and its arguments.
#[derive(Debug, Clone)]
pub(crate) struct Command {
    program: PathBuf,
    args: Vec<String>,
}

impl Command {
    /// Finds the command's program: a path, `~/` being `home`, or a plain name on `path` (the bridge's `PATH`). An
    /// error when there is no such program, which the client sees as the endpoint being unavailable.
    pub(crate) fn find(
        line: &CommandLine,
        home: Option<&Path>,
        path: Option<&OsStr>,
    ) -> io::Result<Self> {
        let program = match line
            .program_path(home)
            .map_err(|_| io::Error::new(io::ErrorKind::NotFound, "no home folder for ~/"))?
        {
            Some(program) if program.is_file() => program,
            Some(program) => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("{} isn't a file", program.display()),
                ));
            }
            None => path
                .into_iter()
                .flat_map(std::env::split_paths)
                .map(|folder| folder.join(line.program()))
                .find(|candidate| candidate.is_file())
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("no {} on PATH", line.program()),
                    )
                })?,
        };
        Ok(Self {
            program,
            args: line.args().to_vec(),
        })
    }

    /// Starts the command for a stream of `kind`, with `request` on its standard input.
    fn start(&self, kind: &str, request: &Value) -> Result<Running, RemoteError> {
        let mut child = tokio::process::Command::new(&self.program)
            .args(&self.args)
            .arg(kind)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                RemoteError::new(
                    "command_failed",
                    format!("starting {}: {error}", self.program.display()),
                )
            })?;
        let mut stdin = child.stdin.take().expect("standard input is piped");
        let request = serde_json::to_vec(request).expect("a JSON value always serializes");
        // Written beside the output, so a command that answers before reading all of a large request doesn't block;
        // one that never reads it is judged by its exit.
        tokio::spawn(async move {
            let _ = stdin.write_all(&request).await;
        });
        let stdout = child.stdout.take().expect("standard output is piped");
        let stderr = child.stderr.take().expect("standard error is piped");
        Ok(Running {
            child,
            stdout: Some(stdout),
            errors: Some(tokio::spawn(tail(stderr))),
            finished: false,
        })
    }
}

impl Handle<Commands> for Command {
    async fn call(&self, request: Value, _ctx: &Ctx) -> Result<Value, RemoteError> {
        let mut running = self.start("call", &request)?;
        let mut reply = Vec::new();
        let read = running
            .stdout()
            .take(MAX_MSG as u64 + 1)
            .read_to_end(&mut reply)
            .await;
        if reply.len() > MAX_MSG {
            return Err(RemoteError::too_large());
        }
        read.map_err(|error| output_error(&error))?;
        running.finish().await?;
        serde_json::from_slice(&reply).map_err(|error| {
            RemoteError::new(
                "bad_reply",
                format!("the command's output isn't JSON: {error}"),
            )
        })
    }

    async fn subscribe(
        &self,
        request: Value,
        events: EventSink<Value>,
        _ctx: &Ctx,
    ) -> Result<(), RemoteError> {
        let mut running = self.start("subscribe", &request)?;
        let mut lines = BufReader::new(running.stdout());
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = (&mut lines)
                .take(MAX_MSG as u64 + 1)
                .read_until(b'\n', &mut line)
                .await
                .map_err(|error| output_error(&error))?;
            if read == 0 {
                break;
            }
            if line.len() > MAX_MSG {
                return Err(RemoteError::too_large());
            }
            let text = line.strip_suffix(b"\n").unwrap_or(&line);
            let event: Value = serde_json::from_slice(text).map_err(|error| {
                RemoteError::new(
                    "bad_event",
                    format!("a line of the command's output isn't JSON: {error}"),
                )
            })?;
            if events.send(event).await.is_err() {
                // The connection is gone; the command is stopped as the stream is dropped.
                return Ok(());
            }
        }
        running.finish().await
    }

    async fn bytes(
        &self,
        request: Value,
        mut out: ByteSink,
        _ctx: &Ctx,
    ) -> Result<(), RemoteError> {
        let mut running = self.start("bytes", &request)?;
        let stdout = running.stdout();
        let mut buffer = vec![0; MAX_DATA];
        loop {
            // Flow control: while the client has given no credit, this waits, the pipe fills, and the command blocks.
            let n = stdout
                .read(&mut buffer)
                .await
                .map_err(|error| output_error(&error))?;
            if n == 0 {
                break;
            }
            if out.write(&buffer[..n]).await.is_err() {
                return Ok(());
            }
        }
        running.finish().await
    }
}

fn output_error(error: &io::Error) -> RemoteError {
    RemoteError::new(
        "command_failed",
        format!("reading the command's output: {error}"),
    )
}

/// A command running for one stream. Dropped before it finished (the stream canceled, or the connection gone), it
/// sends the command `SIGTERM`; the runtime reaps it.
struct Running {
    child: Child,
    stdout: Option<ChildStdout>,
    errors: Option<JoinHandle<Vec<u8>>>,
    finished: bool,
}

impl Running {
    fn stdout(&mut self) -> &mut ChildStdout {
        self.stdout
            .as_mut()
            .expect("standard output is kept until the end")
    }

    /// Waits for the command to exit: its error, from its standard error, when it exits other than 0.
    async fn finish(&mut self) -> Result<(), RemoteError> {
        drop(self.stdout.take());
        let status = self.child.wait().await;
        self.finished = true;
        let errors = match self.errors.take() {
            Some(errors) => errors.await.unwrap_or_default(),
            None => Vec::new(),
        };
        match status {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(failure(status, &errors)),
            Err(error) => Err(RemoteError::new(
                "command_failed",
                format!("waiting for the command: {error}"),
            )),
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.finished {
            terminate(&mut self.child);
        }
        if let Some(errors) = self.errors.take() {
            errors.abort();
        }
    }
}

#[cfg(unix)]
fn terminate(child: &mut Child) {
    use rustix::process::{Pid, Signal, kill_process};

    let pid = child
        .id()
        .and_then(|pid| i32::try_from(pid).ok())
        .and_then(Pid::from_raw);
    if let Some(pid) = pid
        && let Err(error) = kill_process(pid, Signal::TERM)
    {
        tracing::debug!(%error, "stopping the command failed");
    }
}

#[cfg(not(unix))]
fn terminate(child: &mut Child) {
    if let Err(error) = child.start_kill() {
        tracing::debug!(%error, "stopping the command failed");
    }
}

/// A failed command's error: the last line of its standard error, if that is an error as JSON, else
/// `command_failed` with that line, or with its exit status when it printed nothing.
fn failure(status: ExitStatus, errors: &[u8]) -> RemoteError {
    let text = String::from_utf8_lossy(errors);
    let last = text.lines().map(str::trim).rfind(|line| !line.is_empty());
    match last {
        Some(line) => match serde_json::from_str::<EndError>(line) {
            Ok(error) => {
                let remote = RemoteError::new(error.code, error.message);
                if error.retryable {
                    remote.retryable()
                } else {
                    remote
                }
            }
            Err(_) => RemoteError::new("command_failed", line),
        },
        None => RemoteError::new(
            "command_failed",
            format!("the command exited with {status}"),
        ),
    }
}

/// Reads a command's standard error to its end, so it never blocks on it; keeps the last part.
async fn tail(mut errors: impl AsyncRead + Unpin) -> Vec<u8> {
    let mut tail = Vec::new();
    let mut buffer = [0_u8; 4096];
    loop {
        match errors.read(&mut buffer).await {
            Ok(0) | Err(_) => return tail,
            Ok(n) => {
                tail.extend_from_slice(&buffer[..n]);
                if tail.len() > STDERR_TAIL {
                    tail.drain(..tail.len() - STDERR_TAIL);
                }
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
